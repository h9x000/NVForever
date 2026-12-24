//! The developer picture `NVF_PLAY_DEBUG_PATH_TRACING_SCENE` ([`AID`]) [design]: rays through the world
//! camera's pixels, over the raster picture, so that the traced scene can be held against the drawn
//! one. `instances`: a colour a shape. `normals`: the shading normal. `depth`: green where the ray meets
//! what was drawn (within 1 % of its distance), red where it meets something nearer, blue something
//! farther, magenta nothing, yellow something before the sky.

use super::gather::Shapes;
use super::{SceneBindings, SceneOrigin};
use crate::path_tracing::PtPass;
use bevy::camera::MainPassResolutionOverride;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::Core3d;
use bevy::prelude::*;
use bevy::render::camera::{ExtractedCamera, TemporalJitter};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::RenderApp;
use nvf_pathtrace::scene::{SCENE, VIEW, VIEW_BLIT};

pub(super) const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_SCENE";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Instances,
    Normals,
    Depth,
}

fn mode_of(text: &str) -> Option<Mode> {
    match text.trim() {
        "instances" => Some(Mode::Instances),
        "normals" => Some(Mode::Normals),
        "depth" => Some(Mode::Depth),
        _ => None,
    }
}

#[derive(Resource)]
struct Picture {
    mode: Mode,
    made: Option<Made>,
    refused: bool,
}

struct Made {
    uniform: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    trace: wgpu::ComputePipeline,
    blit_layout: wgpu::BindGroupLayout,
    blit: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    no_depth: wgpu::TextureView,
    target: Option<(UVec2, wgpu::TextureView)>,
}

pub(super) fn build(app: &mut App) {
    let Some(text) = crate::dev_aids::var(AID) else { return };
    let Some(mode) = mode_of(&text) else {
        warn!("path tracing: {AID} takes instances, normals or depth, not {text:?}");
        return;
    };
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.insert_resource(Picture { mode, made: None, refused: false }).add_systems(Core3d, draw.in_set(PtPass::Composite).run_if(resource_exists::<SceneBindings>));
    }
}

/// The kernel's whole text.
fn text() -> String {
    nvf_pathtrace::layout::kernel(&[SCENE, nvf_pathtrace::surface::MATERIAL, VIEW])
}

fn make(device: &wgpu::Device, scene: &SceneBindings, format: wgpu::TextureFormat) -> Result<Made, String> {
    nvf_pathtrace::scoped(device, "the scene's developer picture", || {
        use wgpu::ShaderStages as S;
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let texture = |sample_type| wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pt_view"),
            entries: &[
                entry(0, S::COMPUTE, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, S::COMPUTE, wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: wgpu::TextureFormat::Rgba16Float, view_dimension: wgpu::TextureViewDimension::D2 }),
                entry(2, S::COMPUTE, texture(wgpu::TextureSampleType::Depth)),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("pt_view"), source: wgpu::ShaderSource::Wgsl(text().into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pt_view"),
            bind_group_layouts: &[Some(&layout), Some(&scene.scene_layout), Some(&scene.arrays_layout)],
            immediate_size: 0,
        });
        let trace = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pt_view"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("view"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("pt_view_blit"), entries: &[entry(0, S::FRAGMENT, texture(wgpu::TextureSampleType::Float { filterable: false }))] });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("pt_view_blit"), source: wgpu::ShaderSource::Wgsl(VIEW_BLIT.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("pt_view_blit"), bind_group_layouts: &[Some(&blit_layout)], immediate_size: 0 });
        let blit = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pt_view_blit"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("corner"), compilation_options: wgpu::PipelineCompilationOptions::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("paint"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let flat = |format, usage| {
            let size = wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
            device.create_texture(&wgpu::TextureDescriptor { label: Some("pt_view"), size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] })
        };
        Made {
            uniform: device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_view"), size: 96, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
            layout,
            trace,
            blit_layout,
            blit,
            format,
            no_depth: flat(wgpu::TextureFormat::Depth32Float, wgpu::TextureUsages::TEXTURE_BINDING).create_view(&wgpu::TextureViewDescriptor::default()),
            target: None,
        }
    })
}

type Seen = (Entity, &'static ExtractedCamera, &'static ExtractedView, &'static ViewTarget, Option<&'static ViewPrepassTextures>, Option<&'static MainPassResolutionOverride>, Option<&'static TemporalJitter>);

fn draw(view: ViewQuery<Seen>, shapes: Res<Shapes>, origin: Res<SceneOrigin>, scene: Res<SceneBindings>, mut picture: ResMut<Picture>, (device, queue): (Res<RenderDevice>, Res<RenderQueue>), mut ctx: RenderContext) {
    let (entity, camera, seen, target, prepass, over, jitter) = view.into_inner();
    if shapes.camera != Some(entity) || picture.refused {
        return;
    }
    let Some(size) = over.map(|o| o.0).or(camera.physical_viewport_size).filter(|s| s.min_element() > 0) else { return };
    let device = device.wgpu_device();
    let format = target.main_texture_format();
    let mode = picture.mode;
    if picture.made.as_ref().is_none_or(|m| m.format != format) {
        match make(device, &scene, format) {
            Ok(made) => picture.made = Some(made),
            Err(why) => {
                error!("path tracing: {AID}: {why}");
                picture.refused = true;
                return;
            }
        }
    }
    let Some(made) = &mut picture.made else { return };
    if made.target.as_ref().is_none_or(|t| t.0 != size) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pt_view"),
            size: wgpu::Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        made.target = Some((size, texture.create_view(&wgpu::TextureViewDescriptor::default())));
    }
    let Some((_, out)) = &made.target else { return };

    let mut clip_from_view = seen.clip_from_view;
    if let Some(j) = jitter {
        j.jitter_projection(&mut clip_from_view, size.as_vec2());
    }
    let world_from_view = Mat4::from_translation(-origin.0) * seen.world_from_view.to_matrix();
    let world_from_clip = world_from_view * clip_from_view.inverse();
    let mut words: Vec<u32> = world_from_clip.to_cols_array().iter().map(|v| v.to_bits()).collect();
    words.extend((seen.world_from_view.translation() - origin.0).to_array().map(f32::to_bits));
    words.extend([mode as u32, size.x, size.y, 0, 0]);
    queue.write_buffer(&made.uniform, 0, &nvf_pathtrace::layout::bytes(&words));

    let depth = prepass.and_then(ViewPrepassTextures::depth_only_view).map_or(&made.no_depth, |v| &**v);
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let own = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pt_view"),
        layout: &made.layout,
        entries: &[entry(0, made.uniform.as_entire_binding()), entry(1, wgpu::BindingResource::TextureView(out)), entry(2, wgpu::BindingResource::TextureView(depth))],
    });
    let from = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("pt_view_blit"), layout: &made.blit_layout, entries: &[entry(0, wgpu::BindingResource::TextureView(out))] });
    let encoder = ctx.command_encoder();
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("pt_view"), timestamp_writes: None });
        pass.set_pipeline(&made.trace);
        pass.set_bind_group(0, &own, &[]);
        pass.set_bind_group(1, &scene.scene, &[]);
        pass.set_bind_group(2, &scene.arrays, &[]);
        pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    }
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("pt_view_blit"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target.main_texture_view(), depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
        ..default()
    });
    pass.set_viewport(0.0, 0.0, size.x as f32, size.y as f32, 0.0, 1.0);
    pass.set_scissor_rect(0, 0, size.x, size.y);
    pass.set_pipeline(&made.blit);
    pass.set_bind_group(0, &from, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_aid_names_a_picture_or_none() {
        assert_eq!((mode_of("instances"), mode_of(" normals "), mode_of("depth"), mode_of("1")), (Some(Mode::Instances), Some(Mode::Normals), Some(Mode::Depth), None));
    }
}
