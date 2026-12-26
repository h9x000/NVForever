//! The denoiser and the composite: the traced light averaged over time and space (`temporal.wgsl`,
//! `resolve.wgsl`, `atrous.wgsl`; the method in `filter.wgsl`), given back the surfaces' colour,
//! dimmed by the fog and added to the main texture, with the light in the air over it
//! (`composite.wgsl`).

use crate::fog::Air;
use crate::layout::kernel;
use crate::trace::{COMMON, Entries, Kernel, Raw, SIGNAL_FORMAT, Surfaces, group, texture};
use wgpu::{BindingResource, ShaderStages, TextureFormat, TextureSampleType, TextureView};

const FILTER: &str = include_str!("filter.wgsl");
const TEMPORAL: &str = include_str!("temporal.wgsl");
const RESOLVE: &str = include_str!("resolve.wgsl");
const ATROUS: &str = include_str!("atrous.wgsl");
const COMPOSITE: &str = include_str!("composite.wgsl");

const TEXEL_FORMAT: TextureFormat = TextureFormat::Rgba32Uint;

/// The a-trous passes in order: the pixels between taps, and whether the pass smooths the diffuse and
/// the specular part (else it hands it on).
const STEPS: [(i32, bool, bool); 5] = [(1, true, true), (2, true, true), (4, true, true), (8, true, true), (16, true, false)];

pub fn temporal_text() -> String {
    kernel(&[COMMON, FILTER, TEMPORAL])
}

pub fn resolve_text() -> String {
    kernel(&[COMMON, FILTER, RESOLVE])
}

pub fn atrous_text() -> String {
    kernel(&[COMMON, FILTER, ATROUS])
}

pub fn composite_text() -> String {
    kernel(&[COMMON, crate::fog::GRID, COMPOSITE])
}

/// The averages one frame leaves to the next.
struct Kept {
    diffuse: TextureView,
    specular: TextureView,
    moments: TextureView,
    texels: TextureView,
}

/// The denoiser's textures of one size: 128 bytes a pixel.
pub struct History {
    size: [u32; 2],
    kept: [Kept; 2],
    /// The passes' two, in turn; the last pass's result is [`History::result`].
    work: [[TextureView; 2]; 2],
    /// Which of `kept` the last frame wrote.
    last: usize,
}

impl History {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> History {
        let light = |label| texture(device, label, size, SIGNAL_FORMAT);
        let kept = || Kept {
            diffuse: light("pt_kept_diffuse"),
            specular: light("pt_kept_specular"),
            moments: light("pt_kept_moments"),
            texels: texture(device, "pt_kept_texels", size, TEXEL_FORMAT),
        };
        let work = || [light("pt_work_diffuse"), light("pt_work_specular")];
        History { size, kept: [kept(), kept()], work: [work(), work()], last: 0 }
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// The denoised light, diffuse and specular.
    pub fn result(&self) -> [&TextureView; 2] {
        // `resolve` writes the second pair, and each pass the other of the two.
        let [diffuse, specular] = &self.work[(STEPS.len() + 1) % 2];
        [diffuse, specular]
    }
}

/// The denoiser's kernels.
pub struct Denoiser {
    temporal: Kernel,
    resolve: Kernel,
    atrous: Kernel,
    steps: Vec<wgpu::Buffer>,
}

impl Denoiser {
    pub fn new(device: &wgpu::Device, cache: Option<&wgpu::PipelineCache>) -> Result<Denoiser, String> {
        let compute = || Entries::new(ShaderStages::COMPUTE);
        let temporal = compute()
            .floats(3)
            .textures(1, TextureSampleType::Depth)
            .floats(3)
            .textures(1, TextureSampleType::Uint)
            .floats(3)
            .outputs(&[SIGNAL_FORMAT, SIGNAL_FORMAT, SIGNAL_FORMAT, TEXEL_FORMAT]);
        let resolve = compute().floats(3).textures(1, TextureSampleType::Uint).outputs(&[SIGNAL_FORMAT; 4]);
        let atrous = compute().floats(2).textures(1, TextureSampleType::Uint).floats(1).outputs(&[SIGNAL_FORMAT; 2]).uniform();
        let steps = STEPS.map(|(step, diffuse, specular)| {
            let words = [step as u32, u32::from(diffuse), u32::from(specular), 0];
            wgpu::util::DeviceExt::create_buffer_init(device, &wgpu::util::BufferInitDescriptor { label: Some("pt_atrous_step"), contents: &crate::layout::bytes(&words), usage: wgpu::BufferUsages::UNIFORM })
        });
        Ok(Denoiser {
            temporal: Kernel::new(device, "pt_temporal", "pt_temporal", temporal_text(), &temporal, &[], cache)?,
            resolve: Kernel::new(device, "pt_resolve", "pt_resolve", resolve_text(), &resolve, &[], cache)?,
            atrous: Kernel::new(device, "pt_atrous", "pt_atrous", atrous_text(), &atrous, &[], cache)?,
            steps: steps.into(),
        })
    }

    /// The frame's light through the history into [`History::result`]. The history is this frame's
    /// afterwards: a frame that is not recorded must be followed by one that says `FRAME_RESET`.
    pub fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, surfaces: &Surfaces, raw: &Raw, history: &mut History) {
        let view = BindingResource::TextureView;
        let (old, new) = (&history.kept[history.last], &history.kept[1 - history.last]);
        let [first, second] = &history.work;
        let [s0, s1, _, s3] = surfaces.targets;
        let own = vec![
            frame.as_entire_binding(), view(s0), view(s1), view(s3), view(surfaces.depth), view(surfaces.motion), view(&raw.diffuse), view(&raw.specular),
            view(&old.texels), view(&old.diffuse), view(&old.specular), view(&old.moments),
            view(&first[0]), view(&first[1]), view(&new.moments), view(&new.texels),
        ];
        self.temporal.run(encoder, &[&group(device, "pt_temporal", &self.temporal.layout, own)], history.size);
        let own = vec![
            frame.as_entire_binding(), view(&first[0]), view(&first[1]), view(&new.moments), view(&new.texels),
            view(&new.diffuse), view(&new.specular), view(&second[0]), view(&second[1]),
        ];
        self.resolve.run(encoder, &[&group(device, "pt_resolve", &self.resolve.layout, own)], history.size);
        for (i, step) in self.steps.iter().enumerate() {
            let (from, to) = (&history.work[(i + 1) % 2], &history.work[i % 2]);
            let own = vec![
                frame.as_entire_binding(), view(&from[0]), view(&from[1]), view(&new.texels), view(&new.specular), view(&to[0]), view(&to[1]), step.as_entire_binding(),
            ];
            self.atrous.run(encoder, &[&group(device, "pt_atrous", &self.atrous.layout, own)], history.size);
        }
        history.last = 1 - history.last;
    }
}

/// The composite's pipelines for one format of the main texture.
pub struct Composite {
    layout: wgpu::BindGroupLayout,
    adds: wgpu::RenderPipeline,
    /// The developer's views, in the picture's place.
    replaces: wgpu::RenderPipeline,
    pub format: TextureFormat,
    /// Bound where no light in the air is given.
    clear: Air,
}

impl Composite {
    pub fn new(device: &wgpu::Device, format: TextureFormat, cache: Option<&wgpu::PipelineCache>) -> Result<Composite, String> {
        crate::scoped(device, "pt_composite", || {
            let label = Some("pt_composite");
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label, source: wgpu::ShaderSource::Wgsl(composite_text().into()) });
            let layout = Entries::new(ShaderStages::FRAGMENT).floats(4).textures(1, TextureSampleType::Depth).floats(2).uniform().volume().sampler().floats(1).layout(device, "pt_composite");
            let whole = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::SrcAlpha, operation: wgpu::BlendOperation::Add };
            let pipeline = |blend| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label,
                    layout: Some(&whole),
                    vertex: wgpu::VertexState { module: &module, entry_point: Some("pt_whole"), compilation_options: Default::default(), buffers: &[] },
                    // The alpha carries the Pip-Boy's screen mark (upscaler/prep.rs): never written.
                    fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("pt_composite"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::COLOR })] }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache,
                })
            };
            let (adds, replaces) = (pipeline(Some(wgpu::BlendState { color: add, alpha: add })), pipeline(None));
            Composite { layout, adds, replaces, format, clear: Air::clear(device) }
        })
    }

    /// Adds the light to `target`'s drawn rectangle, then `air` over it; `view` (the frame's): shown in
    /// its place.
    #[allow(clippy::too_many_arguments)] // The frame's parts, each once.
    pub fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, surfaces: &Surfaces, light: [&TextureView; 2], air: Option<&Air>, target: &TextureView, size: [u32; 2], view: u32) {
        let mut own = vec![frame.as_entire_binding()];
        own.extend(surfaces.targets.iter().chain([&surfaces.depth, &light[0], &light[1]]).map(|v| BindingResource::TextureView(v)));
        let air = air.unwrap_or(&self.clear);
        own.extend([air.row.as_entire_binding(), BindingResource::TextureView(&air.rest), BindingResource::Sampler(&air.sampler), BindingResource::TextureView(&air.rays)]);
        let own = group(device, "pt_composite", &self.layout, own);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pt_composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(0.0, 0.0, size[0] as f32, size[1] as f32, 0.0, 1.0);
        pass.set_scissor_rect(0, 0, size[0], size[1]);
        pass.set_pipeline(if view == 0 { &self.adds } else { &self.replaces });
        pass.set_bind_group(0, &own, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::tests::validated;

    #[test]
    fn the_kernels_are_valid() {
        for (name, text) in [("temporal", temporal_text()), ("resolve", resolve_text()), ("atrous", atrous_text()), ("composite", composite_text())] {
            validated(name, &text);
        }
    }

    #[test]
    fn the_first_persons_share_of_the_depth_is_the_squeezing_shaders() {
        // `enable`s and imports aside, the same number in both files.
        let theirs = include_str!("../../nvf-assets/src/first_person_depth.wesl");
        assert!(theirs.contains("const FIRST_PERSON_DEPTH_SHARE: f32 = 0.015625;"));
        assert!(COMMON.contains("const PT_FIRST_PERSON_DEPTH_SHARE: f32 = 0.015625;"));
        // Only what lies in that share is squeezed: the depth prepass of a camera holds the arms' own.
        assert!(COMMON.contains("depth > 1.0 - PT_FIRST_PERSON_DEPTH_SHARE;"));
    }
}
