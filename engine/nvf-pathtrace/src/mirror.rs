//! What water, glass, smoke and marks take from the traced scene in the main pass's own fragment shaders
//! (`mirror.wgsl`): the library as one module there, its groups past the main pass's, and what stands
//! in for the scene where a view has none.

use crate::fog::Air;
use crate::layout::{kernel, CLOUD_WORDS, FRAME_WORDS, GEOMETRY_WORDS, INFO_WORDS, INSTANCE_WORDS, LAMP_WORDS, MATERIAL_WORDS};
use crate::{array_entries, scene_entries, SceneLayouts};
use wgpu::util::DeviceExt;

const MIRROR: &str = include_str!("mirror.wgsl");

/// The groups of the frame's uniform, the scene's tables and its arrays, in a pipeline of the main
/// pass: a mesh's own end at 3 (view, view arrays, mesh, material).
pub const GROUPS: [u32; 3] = [4, 5, 6];

/// The groups a device has to bind for [`GROUPS`].
pub const LEAST_GROUPS: u32 = GROUPS[2] + 1;

/// The module: the scene's library and mirror.wgsl, their groups 0 to 2 as [`GROUPS`].
pub fn module() -> String {
    let text = kernel(&[crate::scene::SCENE, crate::surface::MATERIAL, crate::surface::LIGHT, crate::trace::COMMON, crate::trace::LAMP_RAY, MIRROR]);
    // From the last: no group is moved onto one still to be moved.
    [2, 1, 0].into_iter().fold(text, |text, i| text.replace(&format!("@group({i})"), &format!("@group({})", GROUPS[i])))
}

/// The layout of the frame's group: its uniform, the air in front (fog.rs [`Air`]) with the mean light in
/// it, and the traced light on the opaque surfaces.
pub fn frame_entries(stages: wgpu::ShaderStages) -> Vec<wgpu::BindGroupLayoutEntry> {
    let ty = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: stages, ty, count: None };
    let air = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false };
    let signal = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
    vec![entry(0, ty), entry(1, ty), entry(2, air), entry(3, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)), entry(4, air), entry(5, signal), entry(6, signal), entry(7, air), entry(8, signal)]
}

/// The entries of [`GROUPS`]' layouts, in order.
pub fn layouts() -> [(&'static str, Vec<wgpu::BindGroupLayoutEntry>); 3] {
    [("pt_mirror_frame", frame_entries(wgpu::ShaderStages::FRAGMENT)), ("pt_scene", scene_entries()), ("pt_arrays", array_entries())]
}

/// What the frame's group holds.
#[derive(Clone, Copy)]
pub struct Given<'a> {
    pub uniform: &'a wgpu::Buffer,
    pub air: &'a Air,
    /// [`crate::fog::Fog::mean_next`].
    pub mean: &'a wgpu::TextureView,
    /// Diffuse and specular light with the surface's colour divided out, of the frame's size; of another
    /// size: none, and a mark is lit by rays of its own.
    pub signal: [&'a wgpu::TextureView; 2],
}

/// What stands in for the air and the traced light where there is none.
pub struct Clear {
    air: Air,
    signal: wgpu::TextureView,
}

impl Clear {
    pub fn new(device: &wgpu::Device) -> Clear {
        Clear { air: Air::clear(device), signal: crate::trace::texture(device, "pt_no_light", [1; 2], crate::trace::SIGNAL_FORMAT) }
    }

    /// A frame with neither.
    pub fn given<'a>(&'a self, uniform: &'a wgpu::Buffer) -> Given<'a> {
        Given { uniform, air: &self.air, mean: &self.air.sum, signal: [&self.signal; 2] }
    }
}

/// The frame's group, and all three for a view without the traced scene.
pub struct Mirror {
    frame: wgpu::BindGroupLayout,
    clear: Clear,
    /// An empty scene and a frame of zeros, which the shader takes for none (`pt_mirror_on`).
    pub without: [wgpu::BindGroup; 3],
}

impl Mirror {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Mirror, String> {
        crate::scoped(device, "the mirrors' groups", || Mirror::make(device, queue))
    }

    fn make(device: &wgpu::Device, queue: &wgpu::Queue) -> Mirror {
        let layouts = SceneLayouts::new(device);
        let frame = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("pt_mirror_frame"), entries: &frame_entries(wgpu::ShaderStages::FRAGMENT) });
        let zeros = |words: usize, usage| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("pt_no_scene"), contents: &vec![0; 4 * words], usage });
        let uniform = zeros(FRAME_WORDS, wgpu::BufferUsages::UNIFORM);
        let tables = [INFO_WORDS, INSTANCE_WORDS, GEOMETRY_WORDS, MATERIAL_WORDS, LAMP_WORDS, 4].map(|words| zeros(words, wgpu::BufferUsages::STORAGE));
        let blank = |layers, dimension| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pt_no_scene"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: layers },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(dimension), ..Default::default() })
        };
        let (cube, texture) = (blank(6, wgpu::TextureViewDimension::Cube), blank(1, wgpu::TextureViewDimension::D2));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("pt_no_scene"), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("pt_no_scene"),
            max_instances: 1,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        // Built once, empty: one that was never built may not be bound to a draw.
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pt_no_scene") });
        encoder.build_acceleration_structures(std::iter::empty(), std::iter::once(&tlas));
        queue.submit([encoder.finish()]);

        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let mut entries = vec![entry(0, tlas.as_binding())];
        entries.extend(tables.iter().zip(1..).map(|(table, binding)| entry(binding, table.as_entire_binding())));
        entries.extend([entry(7, wgpu::BindingResource::TextureView(&cube)), entry(8, wgpu::BindingResource::Sampler(&sampler))]);
        let cloud = zeros(CLOUD_WORDS, wgpu::BufferUsages::UNIFORM);
        entries.extend([entry(9, cloud.as_entire_binding()), entry(10, wgpu::BindingResource::TextureView(&texture)), entry(11, wgpu::BindingResource::Sampler(&sampler))]);
        let scene = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("pt_no_scene"), layout: &layouts.scene, entries: &entries });
        let (words, textures, samplers) = ([tables[1].as_entire_buffer_binding()], [&texture], [&sampler]);
        let arrays = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pt_no_scene"),
            layout: &layouts.arrays,
            entries: &[
                entry(0, wgpu::BindingResource::BufferArray(&words)),
                entry(1, wgpu::BindingResource::BufferArray(&words)),
                entry(2, wgpu::BindingResource::TextureViewArray(&textures)),
                entry(3, wgpu::BindingResource::SamplerArray(&samplers)),
            ],
        });
        let clear = Clear::new(device);
        let uniform = frame_group(device, &frame, clear.given(&uniform));
        Mirror { frame, clear, without: [uniform, scene, arrays] }
    }

    /// The first of [`GROUPS`] with a frame's own uniform, air and its mean light, and traced light.
    pub fn frame(&self, device: &wgpu::Device, uniform: &wgpu::Buffer, air: Option<(&Air, &wgpu::TextureView)>, signal: Option<[&wgpu::TextureView; 2]>) -> wgpu::BindGroup {
        let none = self.clear.given(uniform);
        let (air, mean) = air.unwrap_or((none.air, none.mean));
        frame_group(device, &self.frame, Given { air, mean, signal: signal.unwrap_or(none.signal), ..none })
    }
}

/// Of [`frame_entries`]' layout.
pub fn frame_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, given: Given<'_>) -> wgpu::BindGroup {
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let view = wgpu::BindingResource::TextureView;
    let entries = [
        entry(0, given.uniform.as_entire_binding()),
        entry(1, given.air.row.as_entire_binding()),
        entry(2, view(&given.air.sum)),
        entry(3, wgpu::BindingResource::Sampler(&given.air.sampler)),
        entry(4, view(given.mean)),
        entry(5, view(given.signal[0])),
        entry(6, view(given.signal[1])),
        entry(7, view(&given.air.rest)),
        entry(8, view(&given.air.rays)),
    ];
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("pt_mirror_frame"), layout, entries: &entries })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::tests::validated;

    #[test]
    fn the_module_is_valid_and_binds_past_the_main_passes_groups() {
        let module = validated("mirror", &module());
        let mut groups: Vec<_> = module.global_variables.iter().filter_map(|(_, g)| g.binding.as_ref()).map(|b| (b.group, b.binding)).collect();
        groups.sort_unstable();
        let mut want: Vec<_> = layouts().iter().zip(GROUPS).flat_map(|((_, entries), group)| entries.iter().map(move |e| (group, e.binding))).collect();
        want.sort_unstable();
        assert_eq!(groups, want);
    }

    /// `pt_mirror_lift` is the tracer's `pt_lift`, which is in a file of the kernel's own bindings.
    #[test]
    fn its_rays_start_as_the_tracers() {
        let body = |text: &str, name: &str| {
            let from = text.find(&format!("fn {name}(")).expect("the function");
            let text = &text[text[from..].find('{').expect("its body") + from..];
            text[..text.find("\n}").expect("its end")].to_string()
        };
        let trace = include_str!("path.wgsl").replace("\r\n", "\n");
        assert_eq!(body(&MIRROR.replace("\r\n", "\n"), "pt_mirror_lift"), body(&trace, "pt_lift"));
    }

    /// Nothing in it is random: no denoiser sees it.
    #[test]
    fn it_takes_no_random_number() {
        assert!(!MIRROR.contains("pt_random"));
    }
}
