//! The guides of DLSS Ray Reconstruction (`guides.wgsl`; docs/design/dlss-ray-reconstruction.md):
//! textures of the drawn size, filled once a frame from the raster surfaces and the tracer's
//! specular hit distance, or with neutral values for a picture that was not traced.

/// The guides' formats. Linear, as Ray Reconstruction takes no sRGB [documented: DLSS-RR
/// Integration Guide, 3.4.1 and 3.4.2]; sixteen-bit floats for the normals, which it prefers when
/// it computes the reflections' motion itself (3.4.3).
pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const HIT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// The hit distance of the sky and of a ray that met nothing (3.4.9).
pub const FAR_HIT: f32 = 65504.0;

const GUIDES: &str = include_str!("guides.wgsl");
const UNIFORM_WORDS: usize = 16;

/// The textures, each of `size`.
#[derive(Clone)]
pub struct Textures {
    pub size: [u32; 2],
    pub diffuse_albedo: wgpu::Texture,
    pub specular_albedo: wgpu::Texture,
    /// World normal in rgb, linear roughness (its square is the GGX alpha) in a.
    pub normal_roughness: wgpu::Texture,
    pub specular_hit_distance: wgpu::Texture,
}

impl Textures {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Textures {
        let texture = |label, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        Textures {
            size,
            diffuse_albedo: texture("rr_diffuse_albedo", COLOR_FORMAT),
            specular_albedo: texture("rr_specular_albedo", COLOR_FORMAT),
            normal_roughness: texture("rr_normal_roughness", COLOR_FORMAT),
            specular_hit_distance: texture("rr_specular_hit_distance", HIT_FORMAT),
        }
    }
}

/// A pixel's ray in world space, linear in the pixel's clip position:
/// `base + x * ndc.x + y * ndc.y`, one unit long along the view axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rays {
    pub base: [f32; 3],
    pub x: [f32; 3],
    pub y: [f32; 3],
    /// The near plane of the infinite reversed projection: the distance is `near / depth`.
    pub near: f32,
}

impl Rays {
    /// From the view's rotation (its right, up and back axes in the world) and its perspective
    /// projection's inverse, column by column. The subpixel jitter is left out: over half a pixel
    /// the ray turns too little to change an albedo.
    pub fn new(axes: [[f32; 3]; 3], view_from_clip: [[f32; 4]; 4], near: f32) -> Rays {
        let turned = |v: [f32; 3]| std::array::from_fn(|i| axes[0][i] * v[0] + axes[1][i] * v[1] + axes[2][i] * v[2]);
        // At the near plane, clip depth 1.
        let [x, y, z, w] = view_from_clip;
        Rays { base: turned(std::array::from_fn(|i| z[i] + w[i])), x: turned([x[0], x[1], x[2]]), y: turned([y[0], y[1], y[2]]), near }
    }
}

/// What the guides are made from. Every view is of the main texture's size, the drawn rectangle
/// valid.
pub enum Source<'a> {
    /// The path tracer's surfaces (contract.wgsl "THE SURFACES") and its specular signal, whose
    /// alpha is the hit distance; without one every hit is far.
    Surfaces { surface_0: &'a wgpu::TextureView, surface_1: &'a wgpu::TextureView, surface_2: &'a wgpu::TextureView, specular: Option<&'a wgpu::TextureView> },
    /// The developer aid's: the depth alone.
    Neutral { depth: &'a wgpu::TextureView },
}

pub struct Kernel {
    surfaces_layout: wgpu::BindGroupLayout,
    neutral_layout: wgpu::BindGroupLayout,
    out_layout: wgpu::BindGroupLayout,
    surfaces: wgpu::ComputePipeline,
    neutral: wgpu::ComputePipeline,
    /// Bound where there is no specular signal; never read then.
    no_signal: wgpu::TextureView,
}

impl Kernel {
    pub fn new(device: &wgpu::Device) -> Result<Kernel, String> {
        crate::scoped(device, "the guides' kernels", || Self::make(device))
    }

    fn make(device: &wgpu::Device) -> Kernel {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None };
        let uniform = entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None });
        let texture = |binding, sample_type| entry(binding, wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false });
        let float = wgpu::TextureSampleType::Float { filterable: false };
        let out = |binding, format| entry(binding, wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format, view_dimension: wgpu::TextureViewDimension::D2 });
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries });
        let surfaces_layout = layout("rr_guides_surfaces", &[uniform, texture(1, float), texture(2, float), texture(3, float), texture(4, float)]);
        let neutral_layout = layout("rr_guides_neutral", &[uniform, texture(5, wgpu::TextureSampleType::Depth)]);
        let out_layout = layout("rr_guides_out", &[out(0, COLOR_FORMAT), out(1, COLOR_FORMAT), out(2, COLOR_FORMAT), out(3, HIT_FORMAT)]);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rr_guides"), source: wgpu::ShaderSource::Wgsl(GUIDES.into()) });
        let pipeline = |label, first: &wgpu::BindGroupLayout, entry_point| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(first), Some(&out_layout)], immediate_size: 0 });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let surfaces = pipeline("rr_guides_surfaces", &surfaces_layout, "from_surfaces");
        let neutral = pipeline("rr_guides_neutral", &neutral_layout, "neutral");
        let no_signal = Textures::new(device, [1, 1]).diffuse_albedo.create_view(&Default::default());
        Kernel { surfaces_layout, neutral_layout, out_layout, surfaces, neutral, no_signal }
    }

    /// The pass that fills `out`, on `encoder`.
    pub fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, source: &Source, rays: &Rays, out: &Textures) {
        let hits = matches!(source, Source::Surfaces { specular: Some(_), .. });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rr_guides_uniform"),
            size: UNIFORM_WORDS as u64 * 4,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        if let Ok(mut to) = uniform.get_mapped_range_mut(..) {
            to.copy_from_slice(&crate::layout::bytes(&words(rays, hits, out.size)));
        }
        uniform.unmap();
        let bind = |binding, view| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) };
        let first = wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() };
        let group = |layout, entries: &[wgpu::BindGroupEntry]| device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rr_guides"), layout, entries });
        let (pipeline, inputs) = match source {
            Source::Surfaces { surface_0, surface_1, surface_2, specular } => (
                &self.surfaces,
                group(&self.surfaces_layout, &[first, bind(1, surface_0), bind(2, surface_1), bind(3, surface_2), bind(4, specular.unwrap_or(&self.no_signal))]),
            ),
            Source::Neutral { depth } => (&self.neutral, group(&self.neutral_layout, &[first, bind(5, depth)])),
        };
        let views = [&out.diffuse_albedo, &out.specular_albedo, &out.normal_roughness, &out.specular_hit_distance].map(|t| t.create_view(&Default::default()));
        let outputs = group(&self.out_layout, &[bind(0, &views[0]), bind(1, &views[1]), bind(2, &views[2]), bind(3, &views[3])]);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("rr_guides"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &inputs, &[]);
        pass.set_bind_group(1, &outputs, &[]);
        pass.dispatch_workgroups(out.size[0].div_ceil(8), out.size[1].div_ceil(8), 1);
    }
}

/// `Guide` in guides.wgsl.
fn words(rays: &Rays, hits: bool, size: [u32; 2]) -> [u32; UNIFORM_WORDS] {
    let [bx, by, bz] = rays.base.map(f32::to_bits);
    let [xx, xy, xz] = rays.x.map(f32::to_bits);
    let [yx, yy, yz] = rays.y.map(f32::to_bits);
    [bx, by, bz, rays.near.to_bits(), xx, xy, xz, u32::from(hits), yx, yy, yz, 0, size[0], size[1], 0, 0]
}

#[cfg(test)]
mod tests;
