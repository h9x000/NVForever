//! A frame as the game records it: surfaces, trace, denoiser or reference, composite.

use crate::gpu::Gpu;
use crate::scene::{Scene, V3, cross, dot, normalize, scale, sub};
use nvf_pathtrace::denoise::{Composite, Denoiser, History};
use nvf_pathtrace::fog::{Fog, Fogger, Medium, Shaft, Windows};
use nvf_pathtrace::layout::{FRAME_REFERENCE, FRAME_RESET, bytes, kernel};
use nvf_pathtrace::trace::{FRAME_CACHE, Accumulator, COMMON, Frame, Raw, Sums, Surfaces, Tracer};
use nvf_pathtrace::{SceneLayouts, scoped};
use wgpu::util::DeviceExt;

const LIBRARY: &str = include_str!("library.wgsl");
const MAIN: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

type M4 = [f32; 16];

fn mul(a: &M4, b: &M4) -> M4 {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    pub eye: V3,
    pub to: V3,
    pub fov: f32,
}

impl Camera {
    fn axes(&self) -> [V3; 3] {
        let back = normalize(sub(self.eye, self.to));
        let right = normalize(cross([0.0, 1.0, 0.0], back));
        [right, cross(back, right), back]
    }

    /// (clip from world, world from clip) as Bevy's infinite reversed perspective, `jitter` in pixels.
    fn matrices(&self, size: [u32; 2], jitter: [f32; 2]) -> (M4, M4) {
        const NEAR: f32 = 5.0;
        let [r, u, b] = self.axes();
        let f = 1.0 / (0.5 * self.fov).tan();
        let fx = f * size[1] as f32 / size[0] as f32;
        let (jx, jy) = (2.0 * jitter[0] / size[0] as f32, -2.0 * jitter[1] / size[1] as f32);
        let e = self.eye;
        let view = [r[0], u[0], b[0], 0.0, r[1], u[1], b[1], 0.0, r[2], u[2], b[2], 0.0, -dot(r, e), -dot(u, e), -dot(b, e), 1.0];
        let clip = [fx, 0.0, 0.0, 0.0, 0.0, f, 0.0, 0.0, jx, jy, 0.0, -1.0, 0.0, 0.0, NEAR, 0.0];
        let world = [r[0], r[1], r[2], 0.0, u[0], u[1], u[2], 0.0, b[0], b[1], b[2], 0.0, e[0], e[1], e[2], 1.0];
        let unclip = [1.0 / fx, 0.0, 0.0, 0.0, 0.0, 1.0 / f, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0 / NEAR, jx / fx, jy / f, -1.0, 0.0];
        (mul(&clip, &view), mul(&world, &unclip))
    }
}

/// How a run is lit.
#[derive(Clone, Copy)]
pub struct Way {
    pub bounces: u32,
    pub candidates: u32,
    pub reference: bool,
    pub clamp: f32,
    /// More of `PtFrame::flags`.
    pub flags: u32,
    /// Units a millimetre is to light in skin.
    pub skin: f32,
    pub shade: f32,
}

pub const GAME: Way = Way { bounces: 3, candidates: 16, reference: false, clamp: 8.0, flags: 0, skin: 1.0 / 14.3, shade: 0.0 };
/// With the light cache, and no clamp, whose loss is not its own.
pub const CACHED: Way = Way { flags: FRAME_CACHE, clamp: 1e9, ..GAME };
pub const TRUTH: Way = Way { bounces: 3, candidates: 4096, reference: true, clamp: 0.0, flags: 0, skin: 1.0 / 14.3, shade: 0.0 };

pub struct Rig {
    pub gpu: Gpu,
    pub layouts: SceneLayouts,
    tracer: Tracer,
    denoiser: Denoiser,
    accumulator: Accumulator,
    composite: Composite,
    fogger: Fogger,
    find: Own,
    brute: Own,
    air: Own,
    targets: [wgpu::RenderPipeline; 2],
    targets_layout: wgpu::BindGroupLayout,
}

struct Own {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

fn own(device: &wgpu::Device, layouts: &SceneLayouts, text: &str, entry: &str, kinds: &[&str]) -> Own {
    let entries: Vec<_> = kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| wgpu::BindGroupLayoutEntry {
            binding: i as u32,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: match *kind {
                "uniform" => wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                "read" | "write" => wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: *kind == "read" }, has_dynamic_offset: false, min_binding_size: None },
                depth => wgpu::BindingType::Texture { sample_type: if depth == "depth" { wgpu::TextureSampleType::Depth } else { wgpu::TextureSampleType::Float { filterable: false } }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            },
            count: None,
        })
        .collect();
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(entry), entries: &entries });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(entry), source: wgpu::ShaderSource::Wgsl(kernel(&[LIBRARY, COMMON, text]).into()) });
    let whole = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(entry), bind_group_layouts: &[Some(&layout), Some(&layouts.scene), Some(&layouts.arrays)], immediate_size: 0 });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: Some(&whole), module: &module, entry_point: Some(entry), compilation_options: Default::default(), cache: None });
    Own { layout, pipeline }
}

fn bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, resources: &[wgpu::BindingResource]) -> wgpu::BindGroup {
    let entries: Vec<_> = resources.iter().enumerate().map(|(i, r)| wgpu::BindGroupEntry { binding: i as u32, resource: r.clone() }).collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
}

impl Rig {
    pub fn new(gpu: Gpu) -> Result<Rig, String> {
        let device = &gpu.device;
        let layouts = scoped(device, "the scene's layouts", || SceneLayouts::new(device))?;
        // The game makes its kernels before the scene's groups are there, from layouts made alike.
        let alike = SceneLayouts::new(device);
        let start = std::time::Instant::now();
        let tracer = Tracer::new(device, &alike.scene, &alike.arrays, &[LIBRARY], None)?;
        let traced = start.elapsed();
        let fogger = Fogger::new(device, &alike.scene, &alike.arrays, &[LIBRARY], None)?;
        let denoiser = Denoiser::new(device, None)?;
        let composite = Composite::new(device, MAIN, None)?;
        println!("pt-check: kernels made: trace {:.0} ms, the others {:.0} ms", traced.as_secs_f64() * 1e3, (start.elapsed() - traced).as_secs_f64() * 1e3);
        let accumulator = Accumulator::new(device, None)?;
        let (find, brute, air, targets, targets_layout) = scoped(device, "the check's own kernels", || {
            let find = own(device, &layouts, include_str!("surfaces.wgsl"), "check_find", &["uniform", "read", "write"]);
            let brute = own(device, &layouts, include_str!("brute.wgsl"), "brute_trace", &["uniform", "float", "float", "float", "float", "depth", "write"]);
            let air = own(device, &layouts, include_str!("air.wgsl"), "air_trace", &["uniform", "depth", "write"]);
            let buffer = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None }, count: None };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[buffer(0, wgpu::BufferBindingType::Uniform), buffer(1, wgpu::BufferBindingType::Storage { read_only: true })] });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("targets"), source: wgpu::ShaderSource::Wgsl(kernel(&[COMMON, include_str!("targets.wgsl")]).into()) });
            let whole = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            let pipeline = |entry, formats: &[wgpu::TextureFormat], depth: bool| {
                let targets: Vec<_> = formats.iter().map(|f| Some((*f).into())).collect();
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&whole),
                    vertex: wgpu::VertexState { module: &module, entry_point: Some("check_whole"), compilation_options: Default::default(), buffers: &[] },
                    fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), targets: &targets }),
                    primitive: Default::default(),
                    depth_stencil: depth.then(|| wgpu::DepthStencilState { format: wgpu::TextureFormat::Depth32Float, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Always), stencil: Default::default(), bias: Default::default() }),
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
            let targets = [pipeline("check_surfaces", &SURFACE_FORMATS, false), pipeline("check_rest", &[MAIN, wgpu::TextureFormat::Rg16Float], true)];
            (find, brute, air, targets, layout)
        })?;
        Ok(Rig { layouts, tracer, denoiser, accumulator, composite, fogger, find, brute, air, targets, targets_layout, gpu })
    }
}

/// contract.wgsl "THE SURFACES".
const SURFACE_FORMATS: [wgpu::TextureFormat; 4] = [wgpu::TextureFormat::Rgb10a2Unorm, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba8UnormSrgb, wgpu::TextureFormat::Rg16Float];

/// What a frame's picture is made of.
#[derive(Clone, Copy, PartialEq)]
pub enum Light {
    /// Through the denoiser.
    Denoised,
    /// The one frame's, as traced.
    Raw,
    /// The running mean.
    Mean,
}

/// The passes timed, in order.
pub const PASSES: [&str; 4] = ["trace", "denoise", "air", "composite"];

/// A picture being drawn, frame after frame.
pub struct Run<'a> {
    rig: &'a Rig,
    pub size: [u32; 2],
    targets: [wgpu::TextureView; 4],
    depth: wgpu::TextureView,
    motion: wgpu::TextureView,
    pub main: wgpu::TextureView,
    found: wgpu::Buffer,
    pub raw: Raw,
    pub history: History,
    sums: Sums,
    fog: Fog,
    windows: Windows,
    /// The air, its shafts, and whether each frame's stands alone; none: clear.
    pub medium: Option<(Medium, Vec<Shaft>, bool)>,
    brute: wgpu::Buffer,
    frame: u32,
    last: Option<(Camera, [f32; 2])>,
    accumulated: u32,
    /// The scene's time, where it is not the frame's number.
    held: Option<f32>,
    queries: wgpu::QuerySet,
    ticks: wgpu::Buffer,
}

impl Run<'_> {
    pub fn new(rig: &Rig, size: [u32; 2]) -> Run<'_> {
        let device = &rig.gpu.device;
        let texture = |format| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC;
            let size = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
            device.create_texture(&wgpu::TextureDescriptor { label: None, size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] }).create_view(&Default::default())
        };
        let pixels = u64::from(size[0] * size[1]);
        let buffer = |size| device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Run {
            rig,
            size,
            targets: SURFACE_FORMATS.map(texture),
            depth: texture(wgpu::TextureFormat::Depth32Float),
            motion: texture(wgpu::TextureFormat::Rg16Float),
            main: texture(MAIN),
            found: buffer(pixels * 96),
            raw: Raw::new(device, size),
            history: History::new(device, size),
            sums: Sums::new(device, size),
            fog: Fog::new(device),
            windows: Windows::new(device),
            medium: None,
            brute: buffer(pixels * 16),
            frame: 0,
            last: None,
            accumulated: 0,
            held: None,
            queries: device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 5 }),
            ticks: device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 40, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false }),
        }
    }

    /// The history and the running mean start over.
    pub fn restart(&mut self) {
        self.last = None;
        self.accumulated = 0;
    }

    /// Denoised frames ahead of a check with nothing moving, for the light cache to fill, as a game's
    /// has before its picture is judged: from empty it takes some hundred frames [observed].
    pub fn settle(&mut self, scene: &mut Scene, camera: Camera, way: Way) {
        self.held = Some(0.0);
        for _ in 0..600 {
            self.frame(scene, camera, [0.0; 2], way, Light::Denoised);
        }
        self.held = None;
    }

    /// Another run of random numbers.
    pub fn seed(&mut self, frame: u32) {
        self.frame = frame;
    }

    fn uniform(&mut self, camera: Camera, jitter: [f32; 2], way: Way) -> wgpu::Buffer {
        let (clip, _) = camera.matrices(self.size, [0.0; 2]);
        let (_, world) = camera.matrices(self.size, jitter);
        let reset = self.last.is_none();
        let (old, old_jitter) = self.last.unwrap_or((camera, jitter));
        let words = Frame {
            world_from_clip: world,
            clip_from_world: clip,
            prev_clip_from_world: old.matrices(self.size, [0.0; 2]).0,
            prev_world_from_clip: old.matrices(self.size, old_jitter).1,
            eye: camera.eye,
            frame: self.frame,
            prev_eye: old.eye,
            flags: way.flags | if reset { FRAME_RESET | ((way.flags & FRAME_CACHE) * 2) } else { 0 } | if way.reference { FRAME_REFERENCE } else { 0 },
            size: self.size,
            bounces: way.bounces,
            candidates: way.candidates,
            clamp_indirect: way.clamp,
            pixel_cone: 2.0 * (0.5 * camera.fov).tan() / self.size[1] as f32,
            accumulated: self.accumulated,
            view: 0,
            bounce_gain: 0.0,
            glow_gain: 0.0,
            skin: way.skin,
            shadow_leak: 0.0,
            contact: 0.0,
            contact_reach: 0.0,
            shade: way.shade,
            shade_rate: 0.02,
            shade_fill: 0.0,
            shade_foot: 0.03,
            shade_sun: 0.8,
            shade_most: 6.0,
            shade_lift: 0.0,
            shade_dark: 0.03,
            shade_day: 0.0,
            shade_by_day: 1.0,
            shade_grey: 0.0,
        }
        .words();
        self.last = Some((camera, jitter));
        self.frame += 1;
        self.accumulated += 1;
        self.rig.gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("frame"), contents: &bytes(&words), usage: wgpu::BufferUsages::UNIFORM })
    }

    fn surfaces(&self, encoder: &mut wgpu::CommandEncoder, scene: &Scene, frame: &wgpu::Buffer) {
        let (rig, device) = (self.rig, &self.rig.gpu.device);
        let group = bind(device, &rig.find.layout, &[frame.as_entire_binding(), scene.moves.as_entire_binding(), self.found.as_entire_binding()]);
        self.dispatch(encoder, &rig.find, &group, scene);
        let group = bind(device, &rig.targets_layout, &[frame.as_entire_binding(), self.found.as_entire_binding()]);
        let color = |view| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } });
        for (i, pipeline) in rig.targets.iter().enumerate() {
            let colors: Vec<_> = if i == 0 { self.targets.iter().map(color).collect() } else { [&self.main, &self.motion].map(color).into() };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &colors,
                depth_stencil_attachment: (i == 1).then_some(wgpu::RenderPassDepthStencilAttachment { view: &self.depth, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Store }), stencil_ops: None }),
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    fn dispatch(&self, encoder: &mut wgpu::CommandEncoder, own: &Own, group: &wgpu::BindGroup, scene: &Scene) {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&own.pipeline);
        for (i, g) in [group, &scene.scene, &scene.arrays].into_iter().enumerate() {
            pass.set_bind_group(i as u32, g, &[]);
        }
        pass.dispatch_workgroups(self.size[0].div_ceil(8), self.size[1].div_ceil(8), 1);
    }

    /// One frame of the game's passes; the picture is in `main` afterwards.
    pub fn frame(&mut self, scene: &mut Scene, camera: Camera, jitter: [f32; 2], way: Way, light: Light) {
        let device = &self.rig.gpu.device;
        let time = self.held.unwrap_or(self.frame as f32);
        let first = self.last.is_none();
        let frame = self.uniform(camera, jitter, way);
        let mut encoder = device.create_command_encoder(&Default::default());
        scene.place(device, &self.rig.gpu.queue, &mut encoder, time);
        self.surfaces(&mut encoder, scene, &frame);
        let surfaces = Surfaces { targets: self.targets.each_ref(), depth: &self.depth, motion: &self.motion };
        let shafts = self.medium.as_ref().map_or(&[][..], |(_, shafts, _)| shafts);
        self.windows.write(&self.rig.gpu.queue, shafts);
        self.rig.fogger.look(device, &mut encoder, &frame, [&scene.scene, &scene.arrays, &self.rig.tracer.aim().group(device, &scene.listed)], &self.windows);
        encoder.write_timestamp(&self.queries, 0);
        self.rig.tracer.record(device, &mut encoder, &frame, &surfaces, nvf_pathtrace::trace::Traced { groups: [&scene.scene, &scene.arrays], listed: &scene.listed, windows: Some(&self.windows) }, &self.raw);
        encoder.write_timestamp(&self.queries, 1);
        match light {
            Light::Denoised => self.rig.denoiser.record(device, &mut encoder, &frame, &surfaces, &self.raw, &mut self.history),
            Light::Raw => {}
            Light::Mean => self.rig.accumulator.record(device, &mut encoder, &frame, &self.raw, &self.sums),
        }
        encoder.write_timestamp(&self.queries, 2);
        if let Some((medium, _, alone)) = &self.medium {
            self.fog.write(&self.rig.gpu.queue, medium, Some(&self.windows), first || *alone);
            self.rig.fogger.record(device, &mut encoder, &frame, [&scene.scene, &scene.arrays, &self.rig.tracer.aim().group(device, &scene.listed)], (&self.depth, self.size, Some(&self.windows)), &mut self.fog);
        }
        encoder.write_timestamp(&self.queries, 3);
        let shown = match light {
            Light::Denoised => self.history.result(),
            Light::Raw => [&self.raw.diffuse, &self.raw.specular],
            Light::Mean => [&self.sums.diffuse, &self.sums.specular],
        };
        self.rig.composite.record(device, &mut encoder, &frame, &surfaces, shown, self.medium.as_ref().map(|_| self.fog.air()), &self.main, self.size, 0);
        encoder.write_timestamp(&self.queries, 4);
        encoder.resolve_query_set(&self.queries, 0..5, &self.ticks, 0);
        self.rig.gpu.queue.submit([encoder.finish()]);
        // Keeps the queue short: a check on a busy PC should not stack up work.
        if self.frame.is_multiple_of(8) {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
    }

    /// The converged picture of the instant `time` of a scene in motion.
    pub fn mean_at(&mut self, scene: &mut Scene, camera: Camera, way: Way, frames: u32, time: f32) -> Picture {
        self.restart();
        self.held = Some(time);
        for _ in 0..frames {
            self.frame(scene, camera, [0.0; 2], way, Light::Mean);
        }
        self.held = None;
        self.picture(&self.main)
    }

    /// The running mean's diffuse light.
    pub fn mean_diffuse(&self) -> Picture {
        self.picture(&self.sums.diffuse)
    }

    /// `picture` less what the surfaces gave out themselves.
    pub fn without_glow(&self, picture: &Picture) -> Picture {
        let found = floats(&self.read_buffer(&self.found));
        let mut out = picture.clone();
        for (t, f) in out.texels.iter_mut().zip(found.as_chunks::<24>().0) {
            for i in 0..3 {
                t[i] = (t[i] - f[16 + i]).max(0.0);
            }
        }
        out
    }

    /// The mean of `frames` frames of the brute-force integrator (8 paths each): light toward the eye.
    pub fn brute(&mut self, scene: &mut Scene, camera: Camera, bounces: u32, frames: u32) -> Picture {
        self.plain(scene, camera, bounces, frames, false)
    }

    /// The light in main.rs `AIR` as air.wgsl finds it.
    pub fn plain_air(&mut self, scene: &mut Scene, camera: Camera, frames: u32) -> Picture {
        self.plain(scene, camera, 0, frames, true)
    }

    fn plain(&mut self, scene: &mut Scene, camera: Camera, bounces: u32, frames: u32, air: bool) -> Picture {
        self.restart();
        let device = &self.rig.gpu.device;
        for i in 0..frames {
            let frame = self.uniform(camera, [0.0; 2], Way { bounces, ..TRUTH });
            let mut encoder = device.create_command_encoder(&Default::default());
            if i == 0 {
                encoder.clear_buffer(&self.brute, 0, None);
            }
            scene.place(device, &self.rig.gpu.queue, &mut encoder, 0.0);
            self.surfaces(&mut encoder, scene, &frame);
            let view = wgpu::BindingResource::TextureView;
            let [a, b, c, d] = &self.targets;
            let own = if air { &self.rig.air } else { &self.rig.brute };
            let resources = if air { vec![frame.as_entire_binding(), view(&self.depth), self.brute.as_entire_binding()] } else { vec![frame.as_entire_binding(), view(a), view(b), view(c), view(d), view(&self.depth), self.brute.as_entire_binding()] };
            let group = bind(device, &own.layout, &resources);
            self.dispatch(&mut encoder, own, &group, scene);
            self.rig.gpu.queue.submit([encoder.finish()]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        self.restart();
        let texels = floats(&self.read_buffer(&self.brute));
        Picture { size: self.size, texels: texels.as_chunks::<4>().0.iter().map(|t| if t[3] > 0.0 { [t[0] / t[3], t[1] / t[3], t[2] / t[3], 1.0] } else { [0.0; 4] }).collect() }
    }

    /// The last frame's passes in milliseconds.
    pub fn times(&self) -> [f64; 4] {
        let t: Vec<u64> = self.read_buffer(&self.ticks).as_chunks::<8>().0.iter().map(|b| u64::from_le_bytes(*b)).collect();
        let period = f64::from(self.rig.gpu.queue.get_timestamp_period()) * 1e-6;
        std::array::from_fn(|i| t[i + 1].saturating_sub(t[i]) as f64 * period)
    }

    fn read_buffer(&self, from: &wgpu::Buffer) -> Vec<u8> {
        self.read(from.size(), |encoder, to| encoder.copy_buffer_to_buffer(from, 0, to, 0, from.size()))
    }

    fn read(&self, size: u64, copy: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::Buffer)) -> Vec<u8> {
        let device = &self.rig.gpu.device;
        let to = device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut encoder = device.create_command_encoder(&Default::default());
        copy(&mut encoder, &to);
        self.rig.gpu.queue.submit([encoder.finish()]);
        to.map_async(wgpu::MapMode::Read, .., |r| r.expect("the readback maps"));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        to.get_mapped_range(..).expect("mapped").to_vec()
    }

    /// An `Rgba16Float` texture of the run's size.
    pub fn picture(&self, view: &wgpu::TextureView) -> Picture {
        let row = (self.size[0] * 8).next_multiple_of(256);
        let bytes = self.read(u64::from(row * self.size[1]), |encoder, to| {
            let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
            encoder.copy_texture_to_buffer(view.texture().as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: to, layout }, wgpu::Extent3d { width: self.size[0], height: self.size[1], depth_or_array_layers: 1 });
        });
        let texels = bytes.chunks(row as usize).flat_map(|line| line[..self.size[0] as usize * 8].as_chunks::<8>().0).map(|t| std::array::from_fn(|i| half(u16::from_le_bytes([t[2 * i], t[2 * i + 1]])))).collect();
        Picture { size: self.size, texels }
    }
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

fn half(h: u16) -> f32 {
    let (sign, exponent, part) = (if h >> 15 == 1 { -1.0 } else { 1.0 }, i32::from(h >> 10 & 31), f32::from(h & 1023));
    sign * match exponent {
        0 => part * 2f32.powi(-24),
        31 if part == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        e => (1.0 + part / 1024.0) * 2f32.powi(e - 15),
    }
}

#[derive(Clone)]
pub struct Picture {
    pub size: [u32; 2],
    pub texels: Vec<[f32; 4]>,
}

impl Picture {
    /// The means of its blocks of 8 by 8 pixels: a 64th of the noise, and all that is wrong over an area.
    pub fn coarse(&self) -> Picture {
        let size = self.size.map(|s| s / 8);
        let block = |x: u32, y: u32| (0..64).fold([0.0; 4], |sum, k| {
            let t = self.texels[((8 * y + k / 8) * self.size[0] + 8 * x + k % 8) as usize];
            std::array::from_fn(|i| sum[i] + t[i] / 64.0)
        });
        Picture { size, texels: (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| (x, y))).map(|(x, y)| block(x, y)).collect() }
    }

    pub fn unsound(&self) -> usize {
        self.texels.iter().filter(|t| t.iter().any(|c| !c.is_finite() || *c < 0.0)).count()
    }

    /// The mean brightness of the pixels `of` takes (its place in 0..1).
    pub fn mean(&self, of: impl Fn(f32, f32) -> bool) -> f64 {
        let (mut sum, mut count) = (0.0, 0.0);
        for (i, t) in self.texels.iter().enumerate() {
            if of((i as u32 % self.size[0]) as f32 / self.size[0] as f32, (i as u32 / self.size[0]) as f32 / self.size[1] as f32) {
                sum += luminance(t);
                count += 1.0;
            }
        }
        sum / f64::max(count, 1.0)
    }

    /// The mean squared error against `truth`, each pixel's over its brightness squared.
    pub fn error(&self, truth: &Picture) -> f64 {
        let each = self.texels.iter().zip(&truth.texels).map(|(a, b)| {
            let square: f64 = (0..3).map(|i| f64::from(a[i] - b[i]).powi(2)).sum::<f64>() / 3.0;
            square / (luminance(b).powi(2) + 0.01)
        });
        // The brightest thousandth (edges the denoiser and the mean see apart) does not speak for all.
        let mut all: Vec<f64> = each.collect();
        all.sort_by(f64::total_cmp);
        let kept = all.len() - all.len() / 1000;
        all[..kept].iter().sum::<f64>() / kept as f64
    }

    /// Written as a PPM, tone mapped as x / (1 + x) x 1.6 with sRGB's gamma.
    pub fn write(&self, name: &str) {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/pt-check");
        let mut out = format!("P6\n{} {}\n255\n", self.size[0], self.size[1]).into_bytes();
        out.extend(self.texels.iter().flat_map(|t| [t[0], t[1], t[2]]).map(|c| ((c / (1.0 + c) * 1.6).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0 + 0.5) as u8));
        if let Err(e) = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(name), out)) {
            println!("pt-check: {name} not written: {e}");
        }
    }
}

pub fn luminance(t: &[f32; 4]) -> f64 {
    f64::from(0.2126 * t[0] + 0.7152 * t[1] + 0.0722 * t[2])
}

/// The game's jitter in kind: Halton 2, 3, in pixels about 0.
pub fn halton(i: u32) -> [f32; 2] {
    let radical = |mut n: u32, base: u32| {
        let (mut f, mut r) = (1.0, 0.0);
        while n > 0 {
            f /= base as f32;
            r += f * (n % base) as f32;
            n /= base;
        }
        r - 0.5
    };
    [radical(i % 32 + 1, 2), radical(i % 32 + 1, 3)]
}

/// How far a camera went, for the paths it walks.
pub fn along(from: V3, way: V3, t: f32) -> V3 {
    crate::scene::add(from, scale(way, t))
}
