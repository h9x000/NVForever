//! The scene's kernel texts ([`SCENE`], after the contract; [`SKIN`], a kernel of its own) and the
//! pipelines that move vertices ahead of the structures' builds ([`Deformer`]).

use crate::scoped;

/// Rays through the scene, and the corners of the triangle a ray met.
pub const SCENE: &str = include_str!("scene.wgsl");
/// Skinned meshes and leaf cards into the vertices their structures are built from.
pub const SKIN: &str = include_str!("skin.wgsl");
/// The developer picture of the scene, after [`SCENE`] and the materials.
pub const VIEW: &str = include_str!("scene_view.wgsl");
/// That picture over the main texture.
pub const VIEW_BLIT: &str = include_str!("scene_view_blit.wgsl");

/// Words of a deformed vertex: its position and its normal.
pub const DEFORMED_WORDS: u32 = 6;
/// Bytes of a deformed vertex, the stride its structure is built with.
pub const DEFORMED_STRIDE: u64 = 4 * DEFORMED_WORDS as u64;
/// Bytes from one [`Job`] to the next in their buffer: the most any device asks of a uniform's
/// dynamic offset [documented: Vulkan spec, required limits, `minUniformBufferOffsetAlignment`].
pub const JOB_STRIDE: u64 = 256;
const JOB_WORDS: usize = 12;
const JOB_BYTES: u64 = 4 * JOB_WORDS as u64;
const GROUP: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// Its joints' place, in scene space.
    Skin { joint_at: u32, weight_at: u32, first_joint: u32 },
    /// Each leaf card in a plane of its own, in the mesh's space.
    Leaves { corner_at: u32 },
}

/// One mesh's vertices to move: offsets in words into a vertex, as [`crate::layout::Geometry`]'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub first_vertex: u32,
    pub vertices: u32,
    pub stride: u32,
    pub normal_at: u32,
    pub kind: JobKind,
    /// The first word written.
    pub out_at: u32,
}

impl Job {
    pub fn words(&self) -> [u32; JOB_WORDS] {
        let (joint_at, weight_at, first_joint, corner_at) = match self.kind {
            JobKind::Skin { joint_at, weight_at, first_joint } => (joint_at, weight_at, first_joint, 0),
            JobKind::Leaves { corner_at } => (0, 0, 0, corner_at),
        };
        [self.first_vertex, self.vertices, self.stride, self.normal_at, joint_at, weight_at, first_joint, corner_at, self.out_at, 0, 0, 0]
    }
}

/// The two pipelines of skin.wgsl. The caller owns the buffers: jobs [`JOB_STRIDE`] apart in a uniform
/// buffer, joints of three rows (`vec4<f32>`) each, the vertices moved.
pub struct Deformer {
    layout: wgpu::BindGroupLayout,
    skin: wgpu::ComputePipeline,
    leaves: wgpu::ComputePipeline,
}

impl Deformer {
    pub fn new(device: &wgpu::Device) -> Result<Deformer, String> {
        scoped(device, "the scene's vertex kernels", || {
            let storage = |read_only| wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None };
            let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None };
            let job = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: std::num::NonZeroU64::new(JOB_BYTES) };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("pt_skin"),
                entries: &[entry(0, job), entry(1, storage(true)), entry(2, storage(true)), entry(3, storage(false))],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("pt_skin"), source: wgpu::ShaderSource::Wgsl(SKIN.into()) });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("pt_skin"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            let pipeline = |entry: &str| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    cache: None,
                })
            };
            let (skin, leaves) = (pipeline("skin"), pipeline("leaves"));
            Deformer { layout, skin, leaves }
        })
    }

    /// The group for meshes whose vertices are in `vertices`.
    pub fn bind(&self, device: &wgpu::Device, jobs: &wgpu::Buffer, vertices: &wgpu::Buffer, joints: &wgpu::Buffer, deformed: &wgpu::Buffer) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pt_skin"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: jobs, offset: 0, size: std::num::NonZeroU64::new(JOB_BYTES) }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: vertices.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: joints.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: deformed.as_entire_binding() },
            ],
        })
    }

    /// Move the vertices of `job`, the `row`th of the jobs' buffer, with its vertices' group.
    pub fn record(&self, pass: &mut wgpu::ComputePass<'_>, group: &wgpu::BindGroup, row: u32, job: &Job) {
        pass.set_pipeline(match job.kind {
            JobKind::Skin { .. } => &self.skin,
            JobKind::Leaves { .. } => &self.leaves,
        });
        pass.set_bind_group(0, group, &[row * JOB_STRIDE as u32]);
        pass.dispatch_workgroups(job.vertices.div_ceil(GROUP), 1, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::kernel;

    /// material.wgsl's one function the scene's library calls.
    const SOLID: &str = "fn pt_alpha_solid(instance: u32, primitive: u32, bary: vec2<f32>) -> bool {
        let g = pt_instances[instance].geometry;
        return pt_blend2(g, pt_triangle(g, primitive), pt_geometries[g].uv0_at, pt_weights(bary)).x > 0.5;
    }";
    const ENTRY: &str = "@group(0) @binding(0) var<storage, read_write> out: array<vec4<f32>>;
    @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
        let hit = pt_closest(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 0.0, 100.0, PT_MASK_ALL);
        let seen = pt_visible(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 0.0, 100.0, PT_MASK_LAMP);
        let g = pt_instances[hit.instance].geometry;
        let tri = pt_triangle(g, hit.primitive);
        out[id.x] = pt_blend4(g, tri, pt_geometries[g].tangent_at, pt_weights(hit.bary))
            + vec4<f32>(pt_normal(g, tri.x) + pt_position(g, tri.y) + pt_blend3(g, tri, 0u, pt_weights(hit.bary)), select(0.0, 1.0, seen));
    }";

    fn validated(text: &str) -> (naga::Module, naga::valid::ModuleInfo) {
        use naga::valid::Capabilities as C;
        let module = naga::front::wgsl::parse_str(text).unwrap_or_else(|e| panic!("{}", e.emit_to_string(text)));
        let can = C::RAY_QUERY
            | C::STORAGE_BUFFER_BINDING_ARRAY
            | C::STORAGE_BUFFER_BINDING_ARRAY_NON_UNIFORM_INDEXING
            | C::TEXTURE_AND_SAMPLER_BINDING_ARRAY
            | C::TEXTURE_AND_SAMPLER_BINDING_ARRAY_NON_UNIFORM_INDEXING;
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), can)
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(text)));
        (module, info)
    }

    /// The library after the contract is valid, and its slabs, named by what each ray met, are read as
    /// not uniform: without the decoration a driver may take one lane's slab for all of them.
    #[test]
    fn the_scenes_library_is_valid_and_reads_its_slabs_apart() {
        let (module, info) = validated(&kernel(&[SCENE, SOLID, ENTRY]));
        let options = naga::back::spv::Options { lang_version: (1, 4), ..Default::default() };
        let words = naga::back::spv::write_vec(&module, &info, &options, None).unwrap();
        // OpDecorate <id> NonUniform (71, 5300) [documented: SPIR-V spec].
        let mut at = 5;
        let mut found = 0;
        while at < words.len() {
            let (length, op) = ((words[at] >> 16) as usize, words[at] & 0xffff);
            found += usize::from(op == 71 && words.get(at + 2) == Some(&5300));
            at += length.max(1);
        }
        assert!(found >= 2, "{found} reads decorated");
    }

    #[test]
    fn the_developer_pictures_kernels_are_valid() {
        validated(&kernel(&[SCENE, SOLID, VIEW]));
        validated(VIEW_BLIT);
    }

    #[test]
    fn the_vertex_kernels_are_valid_and_take_the_jobs_rows() {
        let (module, _) = validated(SKIN);
        let job = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("Job")).unwrap().1;
        assert!(matches!(job.inner, naga::TypeInner::Struct { span, .. } if span as usize == 4 * JOB_WORDS));
        let skin = Job { first_vertex: 1, vertices: 2, stride: 3, normal_at: 4, kind: JobKind::Skin { joint_at: 5, weight_at: 6, first_joint: 7 }, out_at: 9 };
        assert_eq!(skin.words(), [1, 2, 3, 4, 5, 6, 7, 0, 9, 0, 0, 0]);
        assert_eq!(Job { kind: JobKind::Leaves { corner_at: 8 }, ..skin }.words(), [1, 2, 3, 4, 0, 0, 0, 8, 9, 0, 0, 0]);
    }
}
