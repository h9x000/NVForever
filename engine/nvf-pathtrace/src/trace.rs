//! The integrator: direct and bounced light of each pixel's surface, found with ray queries
//! (`trace.wgsl`), and the reference that accumulates it (`reference.wgsl`). The frame's row
//! ([`Frame`]) and the pieces the kernels here and in [`crate::denoise`] are made of.

use crate::aim::{self, AIM, Aim, CACHE, CACHE_CELLS, Listed, SOURCE};
use crate::fog::{WINDOW, Windows};
use crate::layout::{FRAME_WORDS, kernel};
use wgpu::{BindingType, ShaderStages, TextureFormat, TextureSampleType, TextureViewDimension};

/// common.wgsl: what every kernel of the integrator, the denoiser and the composite has.
pub const COMMON: &str = include_str!("common.wgsl");
/// `pt_lamp_open`: after the library.
pub const LAMP_RAY: &str = include_str!("lamp_ray.wgsl");
const SCATTER: &str = include_str!("scatter.wgsl");
const PATH: &str = include_str!("path.wgsl");
const TRACE: &str = include_str!("trace.wgsl");
const GATHER: &str = include_str!("cache_gather.wgsl");
const RESOLVE: &str = include_str!("cache_resolve.wgsl");
const SHADE: &str = include_str!("shade.wgsl");
const SETTLE: &str = include_str!("shade_settle.wgsl");
const REFERENCE: &str = include_str!("reference.wgsl");

/// Bits of `PtFrame::flags` past the contract's (common.wgsl).
pub const FRAME_WHITE_NOISE: u32 = 4;
pub const FRAME_NO_MOTION: u32 = 8;
pub const FRAME_UNTRACED: u32 = 16;
pub const FRAME_CACHE: u32 = 32;
pub const FRAME_FRESH: u32 = 64;
pub const FRAME_HURRY: u32 = 128;
pub const FRAME_WARY: u32 = 256;
/// How many frames from [`FRAME_HURRY`] on, itself with them, carry [`FRAME_WARY`].
pub const WARY_FRAMES: u32 = 60;

/// `PtFrame::view` by name, from 1 (common.wgsl's `PT_VIEW_*`).
pub const VIEWS: [&str; 12] =
    ["raw-diffuse", "raw-specular", "diffuse", "specular", "normal", "surface", "base", "traced-normal", "traced-base", "traced-instance", "light-cache", "shade"];

/// Whether a view shows the traced signals themselves, not the denoiser's.
pub fn view_is_raw(view: u32) -> bool {
    matches!(view, 1 | 2) || view >= 8
}

/// cache.wgsl's `PT_CACHE_WORDS`, cache_gather.wgsl's `PT_CACHE_BLOCK`.
const CACHE_SAMPLE_WORDS: u32 = 6;
const CACHE_BLOCK: u32 = 5;

/// shade.wgsl's `PT_SHADE_WORDS`, and the words of its `PtShade`.
const SHADE_SUM_WORDS: u32 = 5;
const SHADE_WORDS: u32 = 5;

/// The format of the traced and the denoised light.
pub const SIGNAL_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// `PtFrame`. Matrices are column-major.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub world_from_clip: [f32; 16],
    pub clip_from_world: [f32; 16],
    pub prev_clip_from_world: [f32; 16],
    pub prev_world_from_clip: [f32; 16],
    pub eye: [f32; 3],
    pub frame: u32,
    pub prev_eye: [f32; 3],
    pub flags: u32,
    pub size: [u32; 2],
    pub bounces: u32,
    pub candidates: u32,
    pub clamp_indirect: f32,
    /// The angle a pixel spans, in radians.
    pub pixel_cone: f32,
    pub accumulated: u32,
    pub view: u32,
    /// How many times as much light a surface sends on to the next as its colour says; 0 is 1.
    pub bounce_gain: f32,
    /// How many times brighter a glowing surface is to a ray; 0 is 1.
    pub glow_gain: f32,
    /// Game units a millimetre is to light in skin; 0: none scatters.
    pub skin: f32,
    /// The share of a source's light a shadow lets through; 0 as light is.
    pub shadow_leak: f32,
    /// How much more a near surface darkens the seen one's bounced light than it does; 0 as light is.
    pub contact: f32,
    /// To how far, in units.
    pub contact_reach: f32,
    /// How much contrast the light that is not the sun's loses, by the exponent (shade.wgsl); 0: none.
    pub shade: f32,
    /// This frame's weight in the mean it is drawn to.
    pub shade_rate: f32,
    /// The brightness of light no cell of the cache holds.
    pub shade_fill: f32,
    /// The share of the mean below which nothing rises.
    pub shade_foot: f32,
    /// No light in shadow passes this share of the sun's, or so many times the mean where that is more.
    pub shade_sun: f32,
    pub shade_most: f32,
    /// Stops the darkest is raised besides, and the brightness of light that takes half of them.
    pub shade_lift: f32,
    pub shade_dark: f32,
    /// The share of a room's cells of the light cache lit by straight daylight that takes half of what daylight takes of
    /// the stops; 0: none does. The share of them that much more of it leaves.
    pub shade_day: f32,
    pub shade_by_day: f32,
    /// How far the darkest light goes to grey, 0 to 1.
    pub shade_grey: f32,
}

impl Frame {
    pub fn words(&self) -> [u32; FRAME_WORDS] {
        let mut out = [0; FRAME_WORDS];
        let matrices = [self.world_from_clip, self.clip_from_world, self.prev_clip_from_world, self.prev_world_from_clip];
        for (word, value) in out.iter_mut().zip(matrices.iter().flatten()) {
            *word = value.to_bits();
        }
        let [ex, ey, ez] = self.eye.map(f32::to_bits);
        let [px, py, pz] = self.prev_eye.map(f32::to_bits);
        out[64..].copy_from_slice(&[
            ex, ey, ez, self.frame, px, py, pz, self.flags, self.size[0], self.size[1], self.bounces, self.candidates,
            self.clamp_indirect.to_bits(), self.pixel_cone.to_bits(), self.accumulated, self.view,
            self.bounce_gain.to_bits(), self.glow_gain.to_bits(), self.skin.to_bits(), self.shadow_leak.to_bits(),
            self.contact.to_bits(), self.contact_reach.to_bits(), self.shade.to_bits(), self.shade_rate.to_bits(),
            self.shade_fill.to_bits(), self.shade_foot.to_bits(), self.shade_sun.to_bits(), self.shade_most.to_bits(),
            self.shade_lift.to_bits(), self.shade_dark.to_bits(), self.shade_day.to_bits(), self.shade_by_day.to_bits(),
            self.shade_grey.to_bits(), 0, 0, 0,
        ]);
        out
    }
}

/// The raster's surfaces of a frame (contract.wgsl "THE SURFACES"), as the kernels bind them.
#[derive(Clone, Copy)]
pub struct Surfaces<'a> {
    pub targets: [&'a wgpu::TextureView; 4],
    /// The depth aspect alone, single-sampled.
    pub depth: &'a wgpu::TextureView,
    /// Any float texture where the frame says [`FRAME_NO_MOTION`].
    pub motion: &'a wgpu::TextureView,
}

/// The whole text of the tracing kernel. `library`: scene.wgsl, material.wgsl and light.wgsl, or
/// what stands in for them.
pub fn trace_text(library: &[&str]) -> String {
    let mut parts = library.to_vec();
    parts.extend([COMMON, AIM, CACHE, SHADE, LAMP_RAY, SOURCE, WINDOW, PATH, SCATTER, TRACE]);
    kernel(&parts)
}

fn gather_text(library: &[&str]) -> String {
    let mut parts = library.to_vec();
    parts.extend([COMMON, AIM, CACHE, SHADE, LAMP_RAY, SOURCE, WINDOW, PATH, GATHER]);
    kernel(&parts)
}

pub fn resolve_text() -> String {
    kernel(&[COMMON, AIM, CACHE, SHADE, RESOLVE])
}

pub fn settle_text() -> String {
    kernel(&[COMMON, SHADE, SETTLE])
}

pub fn reference_text() -> String {
    kernel(&[COMMON, REFERENCE])
}

/// A bind group layout's entries, in binding order.
pub(crate) struct Entries {
    stages: ShaderStages,
    list: Vec<wgpu::BindGroupLayoutEntry>,
}

impl Entries {
    /// Binding 0, the frame's uniform.
    pub(crate) fn new(stages: ShaderStages) -> Entries {
        Entries::storage(stages).uniform()
    }

    /// Without the frame.
    pub(crate) fn storage(stages: ShaderStages) -> Entries {
        Entries { stages, list: Vec::new() }
    }

    pub(crate) fn with(mut self, ty: BindingType) -> Entries {
        self.list.push(wgpu::BindGroupLayoutEntry { binding: self.list.len() as u32, visibility: self.stages, ty, count: None });
        self
    }

    pub(crate) fn uniform(self) -> Entries {
        self.with(BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None })
    }

    pub(crate) fn textures(self, count: usize, sample_type: TextureSampleType) -> Entries {
        (0..count).fold(self, |e, _| e.with(BindingType::Texture { sample_type, view_dimension: TextureViewDimension::D2, multisampled: false }))
    }

    pub(crate) fn floats(self, count: usize) -> Entries {
        self.textures(count, TextureSampleType::Float { filterable: false })
    }

    pub(crate) fn outputs(self, formats: &[TextureFormat]) -> Entries {
        formats.iter().fold(self, |e, format| {
            e.with(BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: *format, view_dimension: TextureViewDimension::D2 })
        })
    }

    pub(crate) fn volume(self) -> Entries {
        self.with(BindingType::Texture { sample_type: TextureSampleType::Float { filterable: true }, view_dimension: TextureViewDimension::D3, multisampled: false })
    }

    /// A volume that is read texel by texel, at a binding of its own, the last.
    pub(crate) fn volume_loads(mut self, binding: u32) -> Entries {
        let ty = BindingType::Texture { sample_type: TextureSampleType::Float { filterable: false }, view_dimension: TextureViewDimension::D3, multisampled: false };
        self.list.push(wgpu::BindGroupLayoutEntry { binding, visibility: self.stages, ty, count: None });
        self
    }

    pub(crate) fn volume_output(self, format: TextureFormat) -> Entries {
        self.with(BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format, view_dimension: TextureViewDimension::D3 })
    }

    pub(crate) fn sampler(self) -> Entries {
        self.with(BindingType::Sampler(wgpu::SamplerBindingType::Filtering))
    }

    pub(crate) fn read(self) -> Entries {
        self.with(BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None })
    }

    pub(crate) fn buffer(self) -> Entries {
        self.with(BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None })
    }

    pub(crate) fn layout(&self, device: &wgpu::Device, label: &str) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries: &self.list })
    }
}

/// What a binding holds, in binding order.
pub(crate) fn group(device: &wgpu::Device, label: &str, layout: &wgpu::BindGroupLayout, resources: Vec<wgpu::BindingResource<'_>>) -> wgpu::BindGroup {
    let entries: Vec<_> = resources.into_iter().enumerate().map(|(i, resource)| wgpu::BindGroupEntry { binding: i as u32, resource }).collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(label), layout, entries: &entries })
}

/// One compute kernel and the layout of its own group.
pub(crate) struct Kernel {
    pub(crate) label: &'static str,
    pub(crate) layout: wgpu::BindGroupLayout,
    pub(crate) pipeline: wgpu::ComputePipeline,
}

impl Kernel {
    pub(crate) fn new(
        device: &wgpu::Device,
        label: &'static str,
        entry: &str,
        text: String,
        entries: &Entries,
        scene: &[&wgpu::BindGroupLayout],
        cache: Option<&wgpu::PipelineCache>,
    ) -> Result<Kernel, String> {
        crate::scoped(device, label, || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(text.into()) });
            let layout = entries.layout(device, label);
            let groups: Vec<_> = std::iter::once(&layout).chain(scene.iter().copied()).map(Some).collect();
            let whole = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &groups, immediate_size: 0 });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&whole),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache,
            });
            Kernel { label, layout, pipeline }
        })
    }

    /// One dispatch over `size` pixels.
    pub(crate) fn run(&self, encoder: &mut wgpu::CommandEncoder, groups: &[&wgpu::BindGroup], size: [u32; 2]) {
        self.dispatch(encoder, groups, [size[0].div_ceil(8), size[1].div_ceil(8), 1]);
    }

    pub(crate) fn dispatch(&self, encoder: &mut wgpu::CommandEncoder, groups: &[&wgpu::BindGroup], [x, y, z]: [u32; 3]) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(self.label), timestamp_writes: None });
        pass.set_pipeline(&self.pipeline);
        for (i, group) in groups.iter().enumerate() {
            pass.set_bind_group(i as u32, *group, &[]);
        }
        pass.dispatch_workgroups(x, y, z);
    }
}

/// A texture the kernels write and read, `size` pixels.
pub(crate) fn texture(device: &wgpu::Device, label: &str, size: [u32; 2], format: TextureFormat) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// The traced light of a frame: diffuse, then specular ([`SIGNAL_FORMAT`]).
#[derive(Clone)]
pub struct Raw {
    pub size: [u32; 2],
    pub diffuse: wgpu::TextureView,
    pub specular: wgpu::TextureView,
}

impl Raw {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Raw {
        Raw { size, diffuse: texture(device, "pt_raw_diffuse", size, SIGNAL_FORMAT), specular: texture(device, "pt_raw_specular", size, SIGNAL_FORMAT) }
    }
}

/// What is traced: the scene's bind groups (1 and 2), the glowing surfaces listed of it, and its windows, if any.
#[derive(Clone, Copy)]
pub struct Traced<'a> {
    pub groups: [&'a wgpu::BindGroup; 2],
    pub listed: &'a Listed,
    pub windows: Option<&'a Windows>,
}

/// The tracing kernel, and what aims its rays.
pub struct Tracer {
    kernel: Kernel,
    aim: Aim,
    gather: Kernel,
    resolve: Kernel,
    /// The light cache's samples of a frame; the cache itself is [`Aim`]'s.
    samples: wgpu::Buffer,
    /// The mean of the light in the shade (shade.wgsl): its kernel, a frame's sums, itself.
    settle: Kernel,
    shade_sums: wgpu::Buffer,
    shade: wgpu::Buffer,
    no_windows: Windows,
}

impl Tracer {
    /// `scene` and `arrays`: the layouts of [`crate::SceneLayouts`], or ones made alike. Takes
    /// seconds where the driver has not seen the kernel: on a thread of its own.
    pub fn new(device: &wgpu::Device, scene: &wgpu::BindGroupLayout, arrays: &wgpu::BindGroupLayout, library: &[&str], cache: Option<&wgpu::PipelineCache>) -> Result<Tracer, String> {
        let entries = Entries::new(ShaderStages::COMPUTE).floats(4).textures(1, TextureSampleType::Depth).outputs(&[SIGNAL_FORMAT; 2]).read().volume().sampler().read();
        let aimed = aim::layout(device);
        let kernel = Kernel::new(device, "pt_trace", "pt_trace", trace_text(library), &entries, &[scene, arrays, &aimed], cache)?;
        let entries = Entries::new(ShaderStages::COMPUTE).floats(4).textures(1, TextureSampleType::Depth).buffer().read().volume().sampler();
        let gather = Kernel::new(device, "pt_cache_gather", "pt_cache_gather", gather_text(library), &entries, &[scene, arrays, &aimed], cache)?;
        let resolve = Kernel::new(device, "pt_cache_resolve", "pt_cache_resolve", resolve_text(), &Entries::new(ShaderStages::COMPUTE).buffer().buffer().buffer(), &[], cache)?;
        let settle = Kernel::new(device, "pt_shade_settle", "pt_shade_settle", settle_text(), &Entries::new(ShaderStages::COMPUTE).buffer().buffer(), &[], cache)?;
        let aim = Aim::new(device, scene, arrays, library, cache)?;
        let buffer = |label, words: u32| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 4 * u64::from(words), usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let samples = crate::scoped(device, "pt_cache_new", || buffer("pt_cache_new", CACHE_SAMPLE_WORDS * CACHE_CELLS))?;
        let (shade_sums, shade) = crate::scoped(device, "pt_shade", || (buffer("pt_shade_sums", SHADE_SUM_WORDS), buffer("pt_shade", SHADE_WORDS)))?;
        Ok(Tracer { kernel, aim, gather, resolve, samples, settle, shade_sums, shade, no_windows: Windows::none(device) })
    }

    /// Group 3's maker: its tables are the frame's once [`Self::record`] has run.
    pub fn aim(&self) -> &Aim {
        &self.aim
    }

    pub fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, surfaces: &Surfaces, scene: Traced, out: &Raw) {
        let aimed = self.light_cache(device, encoder, frame, surfaces, &scene, out);
        self.rays(device, encoder, frame, surfaces, &scene, &aimed, out);
    }

    /// The first half of [`Tracer::record`]: where to aim, and the light cache. What [`Tracer::rays`] binds.
    pub fn light_cache(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, surfaces: &Surfaces, scene: &Traced, out: &Raw) -> wgpu::BindGroup {
        self.aim.record(device, encoder, frame, scene.groups, scene.listed);
        let aimed = self.aim.group(device, scene.listed);
        // One path to a block of pixels, 8 x 8 blocks to a group.
        let mut own = vec![frame.as_entire_binding()];
        own.extend(surfaces.targets.iter().chain([&surfaces.depth]).map(|v| wgpu::BindingResource::TextureView(v)));
        own.push(self.samples.as_entire_binding());
        own.extend(scene.windows.unwrap_or(&self.no_windows).resources());
        let own = group(device, "pt_cache_gather", &self.gather.layout, own);
        self.gather.run(encoder, &[&own, scene.groups[0], scene.groups[1], &aimed], out.size.map(|s| s.div_ceil(CACHE_BLOCK)));
        let own = group(device, "pt_cache_resolve", &self.resolve.layout, vec![frame.as_entire_binding(), self.samples.as_entire_binding(), self.aim.cache().as_entire_binding(), self.shade_sums.as_entire_binding()]);
        self.resolve.dispatch(encoder, &[&own], [CACHE_CELLS.div_ceil(64), 1, 1]);
        let own = group(device, "pt_shade_settle", &self.settle.layout, vec![frame.as_entire_binding(), self.shade_sums.as_entire_binding(), self.shade.as_entire_binding()]);
        self.settle.dispatch(encoder, &[&own], [1, 1, 1]);
        aimed
    }

    /// The second half: a path a pixel.
    #[allow(clippy::too_many_arguments)]
    pub fn rays(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, surfaces: &Surfaces, scene: &Traced, aimed: &wgpu::BindGroup, out: &Raw) {
        let mut own = vec![frame.as_entire_binding()];
        own.extend(surfaces.targets.iter().chain([&surfaces.depth, &&out.diffuse, &&out.specular]).map(|v| wgpu::BindingResource::TextureView(v)));
        own.extend(scene.windows.unwrap_or(&self.no_windows).resources());
        own.push(self.shade.as_entire_binding());
        let own = group(device, "pt_trace", &self.kernel.layout, own);
        self.kernel.run(encoder, &[&own, scene.groups[0], scene.groups[1], aimed], out.size);
    }
}

/// The reference's kernel.
pub struct Accumulator {
    kernel: Kernel,
}

/// The reference's running means, and as the composite reads them.
pub struct Sums {
    size: [u32; 2],
    sums: wgpu::Buffer,
    pub diffuse: wgpu::TextureView,
    pub specular: wgpu::TextureView,
}

impl Sums {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Sums {
        let bytes = 32 * u64::from(size[0].max(1)) * u64::from(size[1].max(1));
        Sums {
            size,
            sums: device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_reference_sums"), size: bytes, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false }),
            diffuse: texture(device, "pt_reference_diffuse", size, SIGNAL_FORMAT),
            specular: texture(device, "pt_reference_specular", size, SIGNAL_FORMAT),
        }
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }
}

impl Accumulator {
    pub fn new(device: &wgpu::Device, cache: Option<&wgpu::PipelineCache>) -> Result<Accumulator, String> {
        let entries = Entries::new(ShaderStages::COMPUTE).floats(2).buffer().outputs(&[SIGNAL_FORMAT; 2]);
        Ok(Accumulator { kernel: Kernel::new(device, "pt_reference", "pt_accumulate", reference_text(), &entries, &[], cache)? })
    }

    pub fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, raw: &Raw, sums: &Sums) {
        let view = wgpu::BindingResource::TextureView;
        let own = vec![frame.as_entire_binding(), view(&raw.diffuse), view(&raw.specular), sums.sums.as_entire_binding(), view(&sums.diffuse), view(&sums.specular)];
        let own = group(device, "pt_reference", &self.kernel.layout, own);
        self.kernel.run(encoder, &[&own], sums.size);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The scene's library as contract.wgsl declares it, with nothing in it: what holds the kernels'
    /// calls to the contract while the library's parts are made elsewhere.
    pub(crate) const EMPTY_LIBRARY: &str = "
struct PtHit { t: f32, instance: u32, primitive: u32, bary: vec2<f32>, front: bool, object_to_world: mat4x3<f32>, world_to_object: mat4x3<f32>, through: vec3<f32> }
struct PtSurface { position: vec3<f32>, ng: vec3<f32>, ns: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32, reflectance: f32, transmission: f32, emissive: vec3<f32>, unlit: bool, has_lamp: bool }
fn pt_closest(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> PtHit { var h: PtHit; h.t = -1.0; return h; }
fn pt_visible(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> bool { return true; }
fn pt_light_through(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> vec3<f32> { return vec3(1.0); }
fn pt_first(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> f32 { return -1.0; }
fn pt_surface(hit: PtHit, dir: vec3<f32>, cone_width: f32) -> PtSurface { var s: PtSurface; return s; }
fn pt_alpha_solid(instance: u32, primitive: u32, bary: vec2<f32>) -> bool { return true; }
fn pt_triangle(g: u32, primitive: u32) -> vec3<u32> { return vec3(0u); }
fn pt_vec3(g: u32, vertex: u32, at: u32) -> vec3<f32> { return vec3(0.0); }
fn pt_position(g: u32, vertex: u32) -> vec3<f32> { return vec3(0.0); }
fn pt_normal(g: u32, vertex: u32) -> vec3<f32> { return vec3(0.0); }
fn pt_lamp_light(lamp: PtLamp, at: vec3<f32>) -> vec3<f32> { return lamp.light; }
fn pt_miss(dir: vec3<f32>) -> vec3<f32> { return pt_info.ambient; }
fn pt_miss_air(dir: vec3<f32>) -> vec3<f32> { return pt_info.ambient; }
fn pt_sun_light(at: vec3<f32>) -> vec3<f32> { return pt_info.sun_light * textureSampleLevel(pt_cloud_map, pt_cloud_sampler, at.xz * pt_cloud.uv.xy, 0.0).r; }
";

    /// Parsed and validated with the capabilities the kernels' features give.
    pub(crate) fn validated(name: &str, text: &str) -> naga::Module {
        let module = naga::front::wgsl::parse_str(text).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(text)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(text)));
        module
    }

    #[test]
    fn the_kernels_are_valid() {
        validated("trace", &trace_text(&[EMPTY_LIBRARY]));
        validated("the cache's paths", &gather_text(&[EMPTY_LIBRARY]));
        validated("the mean of the shade", &settle_text());
        validated("reference", &reference_text());
    }

    #[test]
    fn the_frames_words_are_where_the_shader_reads_them() {
        let module = validated("reference", &reference_text());
        let (_, ty) = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("PtFrame")).expect("PtFrame");
        let naga::TypeInner::Struct { members, .. } = &ty.inner else { panic!("PtFrame is no struct") };
        let at = |name: &str| members.iter().find(|m| m.name.as_deref() == Some(name)).map(|m| m.offset as usize / 4).expect("a member");
        let ramp = |from: f32| std::array::from_fn(|i| from + i as f32);
        let frame = Frame {
            world_from_clip: ramp(100.0),
            clip_from_world: ramp(200.0),
            prev_clip_from_world: ramp(300.0),
            prev_world_from_clip: ramp(400.0),
            eye: [1.0, 2.0, 3.0],
            frame: 4,
            prev_eye: [5.0, 6.0, 7.0],
            flags: 8,
            size: [9, 10],
            bounces: 11,
            candidates: 12,
            clamp_indirect: 13.0,
            pixel_cone: 14.0,
            accumulated: 15,
            view: 16,
            bounce_gain: 17.0,
            glow_gain: 18.0,
            skin: 19.0,
            shadow_leak: 20.0,
            contact: 21.0,
            contact_reach: 22.0,
            shade: 23.0,
            shade_rate: 24.0,
            shade_fill: 25.0,
            shade_foot: 26.0,
            shade_sun: 27.0,
            shade_most: 28.0,
            shade_lift: 29.0,
            shade_dark: 30.0,
            shade_day: 31.0,
            shade_by_day: 32.0,
            shade_grey: 33.0,
        };
        let words = frame.words();
        for (name, value) in [("world_from_clip", 100.0), ("clip_from_world", 200.0), ("prev_clip_from_world", 300.0), ("prev_world_from_clip", 400.0), ("eye", 1.0), ("prev_eye", 5.0), ("clamp_indirect", 13.0), ("pixel_cone", 14.0), ("bounce_gain", 17.0), ("glow_gain", 18.0), ("skin", 19.0), ("shadow_leak", 20.0), ("contact", 21.0), ("contact_reach", 22.0), ("shade", 23.0), ("shade_rate", 24.0), ("shade_fill", 25.0), ("shade_foot", 26.0), ("shade_sun", 27.0), ("shade_most", 28.0), ("shade_lift", 29.0), ("shade_dark", 30.0), ("shade_day", 31.0), ("shade_by_day", 32.0), ("shade_grey", 33.0)] {
            assert_eq!(f32::from_bits(words[at(name)]), value, "{name}");
        }
        for (name, value) in [("frame", 4), ("flags", 8), ("size", 9), ("bounces", 11), ("candidates", 12), ("accumulated", 15), ("view", 16)] {
            assert_eq!(words[at(name)], value, "{name}");
        }
    }

    /// scatter.wgsl's spread: over a flat wall it is 1 in each colour, by the integral and by what the
    /// kernel's own choice of a way gives; red goes the farthest.
    #[test]
    fn skin_gives_back_what_it_gets() {
        let text = SCATTER.split("PT_SKIN_SPREAD: vec3<f32> = vec3<f32>(").nth(1).expect("the spread");
        let d: Vec<f64> = text.split(')').next().unwrap_or_default().split(',').map(|v| v.trim().parse().expect("a number")).collect();
        for (d, (l, a)) in d.iter().zip([(3.67f64, 0.44f64), (1.37, 0.22), (0.68, 0.13)]) {
            assert!((d - l / (3.5 + 100.0 * (a - 0.33).powi(4))).abs() < 1e-3, "{d}");
        }
        let spread = |r: f64, d: f64| ((-r / d).exp() + (-r / (3.0 * d)).exp()) / d;
        const STEP: f64 = 0.001;
        for d in &d {
            let whole: f64 = (0..80_000).map(|i| (f64::from(i) + 0.5) * STEP).map(|r| spread(r, *d) / (8.0 * std::f64::consts::PI * r) * 2.0 * std::f64::consts::PI * r * STEP).sum();
            assert!((whole - 1.0).abs() < 1e-3, "{whole}");
        }
        // The kernel's estimate: a colour, a part and a way, weighed by the colours' mean density.
        let mut mean = [0.0f64; 3];
        const WAYS: u32 = 20_000;
        for from in 0..3 {
            for (share, long) in [(0.25, 1.0), (0.75, 3.0)] {
                for i in 0..WAYS {
                    let r = -(1.0 - (f64::from(i) + 0.5) / f64::from(WAYS)).ln() * d[from] * long;
                    let at = [0, 1, 2].map(|c| spread(r, d[c]));
                    for c in 0..3 {
                        mean[c] += at[c] * 3.0 / at.iter().sum::<f64>() * share / 3.0 / f64::from(WAYS);
                    }
                }
            }
        }
        assert!(mean.iter().all(|m| (m - 1.0).abs() < 1e-3), "{mean:?}");
        assert!(d[0] > d[1] && d[1] > d[2]);
    }

    #[test]
    fn the_light_cache_is_as_long_as_the_shader_has_it() {
        let module = validated("the cache's means", &resolve_text());
        let cell = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("PtCached")).expect("PtCached").1;
        let naga::TypeInner::Struct { span, .. } = cell.inner else { panic!("PtCached is no struct") };
        assert_eq!(span, 4 * aim::CACHE_CELL_WORDS);
        assert!(CACHE_CELLS.is_power_of_two());
        let state = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("PtShade")).expect("PtShade").1;
        let naga::TypeInner::Struct { span, .. } = state.inner else { panic!("PtShade is no struct") };
        assert_eq!(span, 4 * SHADE_WORDS);
        for (text, name, value) in [(SHADE, "PT_SHADE_WORDS", SHADE_SUM_WORDS), (CACHE, "PT_CACHE_CELLS", CACHE_CELLS), (CACHE, "PT_CACHE_WORDS", CACHE_SAMPLE_WORDS), (GATHER, "PT_CACHE_BLOCK", CACHE_BLOCK)] {
            assert!(text.contains(&format!("const {name}: u32 = {value}u;")), "{name}");
        }
    }

    /// A cell's three sums are of 32 bits: as many samples as it takes in a frame, each the brightest it can
    /// be and rounded up, do not pass them; and the mean is over those alone.
    #[test]
    fn a_cells_sums_hold_all_the_samples_it_takes() {
        let number = |name: &str| -> f64 {
            let text = CACHE.split(&format!("const {name}: ")).nth(1).unwrap_or_else(|| panic!("{name}"));
            text.split(['=', ';']).nth(1).unwrap_or_default().trim().trim_end_matches('u').parse().unwrap_or_else(|e| panic!("{name}: {e}"))
        };
        assert!(number("PT_CACHE_FULL") * (number("PT_CACHE_MOST") * number("PT_CACHE_UNIT") + 1.0) <= f64::from(u32::MAX));
        assert!(GATHER.contains(">= PT_CACHE_FULL") && RESOLVE.contains("min(pt_cache_new[row + 4u], PT_CACHE_FULL)"));
    }

    /// The clouds shade the sun wherever its light falls: only light.wgsl's `pt_sun_light` reads it bare.
    #[test]
    fn a_path_takes_the_suns_light_with_the_clouds_shade() {
        assert!(!PATH.contains("pt_info.sun_light") && PATH.matches("pt_sun_light(v.position)").count() == 2);
    }

    /// SPIR-V leaves smoothstep undefined where its first edge is not below its second.
    #[test]
    fn every_smoothstep_rises() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        for path in std::fs::read_dir(folder).expect("the sources").flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wgsl")) {
            let text = std::fs::read_to_string(&path).expect("a shader");
            for call in text.split("smoothstep(").skip(1) {
                let mut edges = call.split(',').map(|e| e.trim().trim_start_matches("vec2(").trim_end_matches(')').parse::<f32>());
                if let (Some(Ok(from)), Some(Ok(to))) = (edges.next(), edges.next()) {
                    seen += 1;
                    assert!(from < to, "{}: smoothstep({from}, {to}, ..)", path.display());
                }
            }
        }
        assert!(seen >= 10, "{seen}: they are found");
    }

    #[test]
    fn the_flags_and_views_are_the_shaders() {
        for (name, value) in [("PT_FRAME_WHITE_NOISE", FRAME_WHITE_NOISE), ("PT_FRAME_NO_MOTION", FRAME_NO_MOTION), ("PT_FRAME_UNTRACED", FRAME_UNTRACED), ("PT_FRAME_CACHE", FRAME_CACHE), ("PT_FRAME_FRESH", FRAME_FRESH), ("PT_FRAME_HURRY", FRAME_HURRY), ("PT_FRAME_WARY", FRAME_WARY)] {
            assert!(COMMON.contains(&format!("const {name}: u32 = {value}u;")), "{name}");
        }
        for (i, view) in VIEWS.iter().enumerate() {
            let name = view.replace('-', "_").to_uppercase();
            assert!(COMMON.contains(&format!("const PT_VIEW_{name}: u32 = {}u;", i + 1)), "{name}");
        }
        assert!(view_is_raw(1) && !view_is_raw(3) && !view_is_raw(7) && view_is_raw(8));
    }
}
