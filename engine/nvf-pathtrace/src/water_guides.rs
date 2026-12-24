//! Water's own guides, depth and motion for DLSS Ray Reconstruction (`water_guides.wgsl`), over those of
//! what lies behind it ([`crate::guides`]).

use crate::guides::{Textures, COLOR_FORMAT, HIT_FORMAT};
use crate::layout::kernel;
use crate::SceneLayouts;

const WATER: &str = include_str!("water_guides.wgsl");
/// Of the depth the upscaler reads.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

fn text() -> String {
    kernel(&[crate::scene::SCENE, crate::surface::MATERIAL, crate::surface::LIGHT, crate::trace::COMMON, WATER])
}

pub struct WaterGuides {
    guides_layout: wgpu::BindGroupLayout,
    motion_layout: wgpu::BindGroupLayout,
    guides: wgpu::RenderPipeline,
    motion: wgpu::RenderPipeline,
}

/// What a frame draws them over: `depth` of the drawn size, reversed; `motion` at least that large.
pub struct Target<'a> {
    pub guides: &'a Textures,
    pub depth: &'a wgpu::TextureView,
    pub motion: &'a wgpu::TextureView,
}

impl WaterGuides {
    pub fn new(device: &wgpu::Device, motion_format: wgpu::TextureFormat) -> Result<WaterGuides, String> {
        crate::scoped(device, "the water's guides", || Self::make(device, motion_format))
    }

    fn make(device: &wgpu::Device, motion_format: wgpu::TextureFormat) -> WaterGuides {
        let scene = SceneLayouts::new(device);
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None };
        let frame = entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None });
        let depth = entry(1, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false });
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries });
        let (guides_layout, motion_layout) = (layout("rr_water_guides", &[frame]), layout("rr_water_motion", &[frame, depth]));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rr_water"), source: wgpu::ShaderSource::Wgsl(text().into()) });
        let pipeline = |label, own: &wgpu::BindGroupLayout, entry_point, formats: &[wgpu::TextureFormat], depth_stencil| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(own), Some(&scene.scene), Some(&scene.arrays)], immediate_size: 0 });
            let targets: Vec<_> = formats.iter().map(|format| Some((*format).into())).collect();
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("whole"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry_point), compilation_options: Default::default(), targets: &targets }),
                primitive: Default::default(),
                depth_stencil,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let nearer = wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Greater), stencil: Default::default(), bias: Default::default() };
        let guides = pipeline("rr_water_guides", &guides_layout, "guides", &[COLOR_FORMAT, COLOR_FORMAT, COLOR_FORMAT, HIT_FORMAT], Some(nearer));
        let motion = pipeline("rr_water_motion", &motion_layout, "motion", &[motion_format], None);
        WaterGuides { guides_layout, motion_layout, guides, motion }
    }

    /// Both passes on `encoder`. `frame`: the tracer's uniform of this frame.
    pub fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, scene: [&wgpu::BindGroup; 2], on: &Target) {
        let first = wgpu::BindGroupEntry { binding: 0, resource: frame.as_entire_binding() };
        let depth = wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(on.depth) };
        let group = |layout, entries: &[wgpu::BindGroupEntry]| device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rr_water"), layout, entries });
        let g = on.guides;
        let views = [&g.diffuse_albedo, &g.specular_albedo, &g.normal_roughness, &g.specular_hit_distance].map(|t| t.create_view(&Default::default()));
        let keep = wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store };
        let colour = |view| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: keep });
        let mut draw = |label, pipeline, own: wgpu::BindGroup, colours: &[Option<wgpu::RenderPassColorAttachment>], over: Option<&wgpu::TextureView>| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: colours,
                depth_stencil_attachment: over.map(|view| wgpu::RenderPassDepthStencilAttachment { view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }), stencil_ops: None }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // The motion's texture may be larger than what is drawn.
            pass.set_viewport(0.0, 0.0, g.size[0] as f32, g.size[1] as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, g.size[0], g.size[1]);
            pass.set_pipeline(pipeline);
            for (at, group) in [&own, scene[0], scene[1]].into_iter().enumerate() {
                pass.set_bind_group(at as u32, group, &[]);
            }
            pass.draw(0..3, 0..1);
        };
        draw("rr_water_guides", &self.guides, group(&self.guides_layout, std::slice::from_ref(&first)), &views.each_ref().map(colour), Some(on.depth));
        draw("rr_water_motion", &self.motion, group(&self.motion_layout, &[first, depth]), &[colour(on.motion)], None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shader_is_valid() {
        let module = crate::trace::tests::validated("water_guides", &super::text());
        assert_eq!(module.entry_points.len(), 3);
    }
}
