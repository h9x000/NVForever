//! scene.wgsl and skin.wgsl on the GPU: which side of a triangle is its front, what a ray passes, and
//! where a skinned vertex goes. `cargo test -p nvf-pathtrace --test scene_gpu -- --ignored`.

#[path = "../examples/pt-check/gpu.rs"]
#[allow(dead_code)]
mod gpu;

use gpu::Gpu;
use nvf_pathtrace::layout::{self, bytes, kernel, Geometry, Instance, NONE};
use nvf_pathtrace::scene::{Deformer, Job, JobKind, DEFORMED_STRIDE, DEFORMED_WORDS, JOB_STRIDE, SCENE};
use wgpu::util::DeviceExt;

const KERNEL: &str = "
struct Ray { origin: vec3<f32>, mask: u32, dir: vec3<f32>, tmax: f32 }
struct Out { t: f32, instance: u32, front: u32, visible: u32, normal: vec3<f32>, through: f32, light: vec3<f32>, spare: f32 }
@group(0) @binding(0) var<storage, read> rays: array<Ray>;
@group(0) @binding(1) var<storage, read_write> out: array<Out>;
fn pt_alpha_solid(instance: u32, primitive: u32, bary: vec2<f32>) -> bool {
    let g = pt_instances[instance].geometry;
    return pt_blend2(g, pt_triangle(g, primitive), pt_geometries[g].uv0_at, pt_weights(bary)).x > 0.5;
}
fn pt_glass(instance: u32, primitive: u32, bary: vec2<f32>) -> vec3<f32> {
    return select(vec3<f32>(0.5, 0.8, 1.0), vec3<f32>(-1.0), pt_alpha_solid(instance, primitive, bary));
}
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let ray = rays[id.x];
    let hit = pt_closest(ray.origin, ray.dir, 0.0, ray.tmax, ray.mask);
    var normal = vec3<f32>(0.0);
    if hit.t >= 0.0 {
        let g = pt_instances[hit.instance].geometry;
        normal = normalize(pt_normal(g, pt_triangle(g, hit.primitive).x) * mat3x3<f32>(hit.world_to_object[0], hit.world_to_object[1], hit.world_to_object[2]));
    }
    out[id.x] = Out(hit.t, hit.instance, u32(hit.front), u32(pt_visible(ray.origin, ray.dir, 0.0, ray.tmax, ray.mask)), normal, hit.through.x, pt_light_through(ray.origin, ray.dir, 0.0, ray.tmax, ray.mask), 0.0);
}";

/// A square of 2 by 2 in z = 0 whose corners go counter-clockwise seen from +z, its u 0 on the left
/// and 1 on the right, skinned whole to joint 1: position, normal, uv, joints, weights.
const STRIDE: u32 = 14;
fn square() -> Vec<u32> {
    let mut out = Vec::new();
    for [x, y] in [[-1.0f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
        out.extend([x, y, 0.0, 0.0, 0.0, 1.0, (x + 1.0) / 2.0, 0.0].map(f32::to_bits));
        out.extend([1, 0]);
        out.extend([1.0f32, 0.0, 0.0, 0.0].map(f32::to_bits));
    }
    out
}

/// The columns' rows of a scale along x, then a move.
fn place(x: f32, at: [f32; 3]) -> [f32; 12] {
    [x, 0.0, 0.0, at[0], 0.0, 1.0, 0.0, at[1], 0.0, 0.0, 1.0, at[2]]
}

fn entry(binding: u32, resource: wgpu::BindingResource<'_>) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource }
}

#[test]
#[ignore = "needs a GPU with ray queries"]
fn rays_meet_what_the_picture_draws() {
    let Gpu { device, queue, .. } = Gpu::open().unwrap();
    let make = |usage, words: &[u32]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: &bytes(words), usage });
    let storage = wgpu::BufferUsages::STORAGE;
    // The mesh stands second in its slabs, and ends the vertices': the fixed `maxVertex` names no
    // address past them.
    let vertices = make(storage | wgpu::BufferUsages::BLAS_INPUT, &[vec![0; STRIDE as usize], square()].concat());
    let indices = make(storage | wgpu::BufferUsages::BLAS_INPUT, &[0, 0, 0, 0, 1, 2, 0, 2, 3]);
    let deformed = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 5 * DEFORMED_STRIDE, usage: storage | wgpu::BufferUsages::BLAS_INPUT, mapped_at_creation: false });

    // Joint 1 turns z over (about x) and moves the square to x = 40, z = 3.
    let deformer = Deformer::new(&device).unwrap();
    let job = Job { first_vertex: 1, vertices: 4, stride: STRIDE, normal_at: 3, kind: JobKind::Skin { joint_at: 8, weight_at: 10, first_joint: 1 }, out_at: DEFORMED_WORDS };
    let mut rows = vec![0; JOB_STRIDE as usize / 4];
    rows.extend(job.words());
    let jobs = make(wgpu::BufferUsages::UNIFORM, &rows);
    let mut joints = vec![0.0f32; 24];
    joints.extend([1.0, 0.0, 0.0, 40.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, -1.0, 3.0]);
    let joints = make(storage, &joints.iter().map(|v| v.to_bits()).collect::<Vec<_>>());

    let size = |flags| wgpu::BlasTriangleGeometrySizeDescriptor { vertex_format: wgpu::VertexFormat::Float32x3, vertex_count: 4, index_format: Some(wgpu::IndexFormat::Uint32), index_count: Some(6), flags };
    let blas = |flags| {
        let size = size(flags);
        let made = device.create_blas(
            &wgpu::CreateBlasDescriptor { label: None, flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE, update_mode: wgpu::AccelerationStructureUpdateMode::Build },
            wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![size.clone()] },
        );
        (made, size)
    };
    let opaque = blas(wgpu::AccelerationStructureGeometryFlags::OPAQUE);
    let cut = blas(wgpu::AccelerationStructureGeometryFlags::empty());
    let skinned = blas(wgpu::AccelerationStructureGeometryFlags::OPAQUE);

    let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor { label: None, max_instances: 18, flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE, update_mode: wgpu::AccelerationStructureUpdateMode::Build });
    // Ten units apart along x: one-sided, two-sided, mirrored and one-sided, cut out, skinned.
    tlas[0] = Some(wgpu::TlasInstance::new(&opaque.0, place(1.0, [0.0; 3]), 0, layout::MASK_WORLD));
    tlas[2] = Some(wgpu::TlasInstance::new(&opaque.0, place(1.0, [10.0, 0.0, 0.0]), 1, layout::MASK_FIXTURE));
    tlas[3] = Some(wgpu::TlasInstance::new(&opaque.0, place(-1.0, [20.0, 0.0, 0.0]), 2, layout::MASK_WORLD));
    tlas[5] = Some(wgpu::TlasInstance::new(&cut.0, place(1.0, [30.0, 0.0, 0.0]), 3, layout::MASK_WORLD));
    tlas[7] = Some(wgpu::TlasInstance::new(&skinned.0, place(1.0, [0.0; 3]), 4, layout::MASK_ACTOR));

    // Two panes over nothing, and a wall with a pane before it and one behind it.
    for (slot, at) in [(8, [50.0, 0.0, 0.0]), (9, [50.0, 0.0, 2.0]), (10, [60.0, 0.0, 2.0]), (11, [60.0, 0.0, -2.0])] {
        tlas[slot] = Some(wgpu::TlasInstance::new(&cut.0, place(1.0, at), 5, layout::MASK_GLASS));
    }
    tlas[12] = Some(wgpu::TlasInstance::new(&opaque.0, place(1.0, [60.0, 0.0, 0.0]), 1, layout::MASK_WORLD));

    // More panes than a ray keeps the places of; and one behind an opaque square's back, which is passed.
    for (slot, at) in [(13, [70.0, 0.0, 0.0]), (14, [70.0, 0.0, 1.0]), (15, [70.0, 0.0, 2.0]), (16, [80.0, 0.0, 2.0])] {
        tlas[slot] = Some(wgpu::TlasInstance::new(&cut.0, place(1.0, at), 5, layout::MASK_GLASS));
    }
    tlas[17] = Some(wgpu::TlasInstance::new(&opaque.0, place(1.0, [80.0, 0.0, 0.0]), 0, layout::MASK_WORLD));

    let mesh = Geometry { vertex_slab: 0, index_slab: 0, first_vertex: 1, first_index: 3, stride: STRIDE, normal_at: 3, uv0_at: 6, uv1_at: NONE, tangent_at: NONE, color_at: NONE, deformed_slab: NONE, deformed_first: 0 };
    let geometries = make(storage, &[mesh.words(), Geometry { deformed_slab: 1, deformed_first: DEFORMED_WORDS, ..mesh }.words()].concat());
    let row = |geometry, flags| Instance { geometry, material: 0, flags, shine: 0 }.words();
    let instances = make(storage, &[row(0, layout::FLAG_CULL_BACK), row(0, 0), row(0, layout::FLAG_CULL_BACK), row(0, layout::FLAG_ALPHA_TEST), row(1, 0), row(0, layout::FLAG_ALPHA_TEST | layout::FLAG_GLASS)].concat());

    // Down (-z) and up (+z) through each, beside its diagonal; the cut-out's two halves.
    let down = |x: f32| ([x, 0.3, 5.0], [0.0f32, 0.0, -1.0], 0xbfu32);
    let up = |x: f32| ([x, 0.3, -5.0], [0.0, 0.0, 1.0], 0xbfu32);
    let rays = [down(0.5), up(0.5), down(10.5), up(10.5), down(20.5), up(20.5), down(30.6), down(29.4), down(40.5), up(40.5), ([10.5, 0.3, 5.0], [0.0, 0.0, -1.0], 0xb7), down(49.4), down(59.4), down(50.6), down(69.4), up(79.4)];
    // The solid part of glass again, by a ray for water alone.
    let rays = [&rays[..], &[([50.6, 0.3, 5.0], [0.0, 0.0, -1.0], u32::from(layout::MASK_WATER))]].concat();
    let words: Vec<u32> = rays.iter().flat_map(|(o, d, mask)| [o[0].to_bits(), o[1].to_bits(), o[2].to_bits(), *mask, d[0].to_bits(), d[1].to_bits(), d[2].to_bits(), 100.0f32.to_bits()]).collect();
    let asked = make(storage, &words);
    let answers = 48 * rays.len() as u64;
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: answers, usage: storage | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: answers, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });

    let layouts = nvf_pathtrace::SceneLayouts::new(&device);
    let sky = device.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 6 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[] });
    let sky = sky.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() });
    let flat = device.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d::default(), mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[] });
    let flat = flat.create_view(&Default::default());
    let sampler = device.create_sampler(&Default::default());
    let none = make(storage, &[0; 32]);
    let clear = make(wgpu::BufferUsages::UNIFORM, &[0; layout::CLOUD_WORDS]);
    let scene = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layouts.scene,
        entries: &[
            entry(0, tlas.as_binding()),
            entry(1, none.as_entire_binding()),
            entry(2, instances.as_entire_binding()),
            entry(3, geometries.as_entire_binding()),
            entry(4, none.as_entire_binding()),
            entry(5, none.as_entire_binding()),
            entry(6, none.as_entire_binding()),
            entry(7, wgpu::BindingResource::TextureView(&sky)),
            entry(8, wgpu::BindingResource::Sampler(&sampler)),
            entry(9, clear.as_entire_binding()),
            entry(10, wgpu::BindingResource::TextureView(&flat)),
            entry(11, wgpu::BindingResource::Sampler(&sampler)),
        ],
    });
    let arrays = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layouts.arrays,
        entries: &[
            entry(0, wgpu::BindingResource::BufferArray(&[vertices.as_entire_buffer_binding(), deformed.as_entire_buffer_binding()])),
            entry(1, wgpu::BindingResource::BufferArray(&[indices.as_entire_buffer_binding()])),
            entry(2, wgpu::BindingResource::TextureViewArray(&[&flat])),
            entry(3, wgpu::BindingResource::SamplerArray(&[&sampler; 4])),
        ],
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(kernel(&[SCENE, KERNEL]).into()) });
    let buffer = |binding, read_only| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None }, count: None };
    let own = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[buffer(0, true), buffer(1, false)] });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&own), Some(&layouts.scene), Some(&layouts.arrays)], immediate_size: 0 });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: None, layout: Some(&pipeline_layout), module: &module, entry_point: Some("main"), compilation_options: Default::default(), cache: None });
    let own = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &own, entries: &[entry(0, asked.as_entire_binding()), entry(1, out.as_entire_binding())] });

    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        deformer.record(&mut pass, &deformer.bind(&device, &jobs, &vertices, &joints, &deformed), 1, &job);
    }
    let build = |(blas, size), vertex_buffer, first_vertex, vertex_stride| wgpu::BlasBuildEntry {
        blas,
        geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry { size, vertex_buffer, first_vertex, vertex_stride, index_buffer: Some(&indices), first_index: Some(3), transform_buffer: None, transform_buffer_offset: None }]),
    };
    let stride = 4 * u64::from(STRIDE);
    let builds = [build((&opaque.0, &opaque.1), &vertices, 1, stride), build((&cut.0, &cut.1), &vertices, 1, stride), build((&skinned.0, &skinned.1), &deformed, 1, DEFORMED_STRIDE)];
    encoder.build_acceleration_structures(builds.iter(), std::iter::once(&tlas));
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &own, &[]);
        pass.set_bind_group(1, &scene, &[]);
        pass.set_bind_group(2, &arrays, &[]);
        pass.dispatch_workgroups(rays.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &read, 0, answers);
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data: Vec<u32> = read.slice(..).get_mapped_range().unwrap().as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    // (distance or a miss, instance, front, visible, normal's z)
    let got: Vec<(f32, u32, bool, bool, f32)> = data.as_chunks::<12>().0.iter().map(|w| (f32::from_bits(w[0]), w[1], w[2] == 1, w[3] == 1, f32::from_bits(w[6]))).collect();
    let miss = |visible| (-1.0, NONE, false, visible, 0.0);
    let want = [
        (5.0, 0, true, false, 1.0),
        miss(false), // its back is passed, but shades
        (5.0, 1, true, false, 1.0),
        (5.0, 1, false, false, 1.0),
        miss(false), // mirrored: its winding turns over in the picture
        (5.0, 2, true, false, 1.0),
        (5.0, 3, true, false, 1.0),
        miss(true), // the cut-out half
        (2.0, 4, false, false, -1.0),
        (8.0, 4, true, false, -1.0),
        miss(true), // a fixture, from a lamp's ray
        miss(true), // glass stops nothing
        (5.0, 1, true, false, 1.0),
        (3.0, 5, true, true, 1.0), // but where its texture is solid (`pt_visible` knows no glass)
        miss(true),
        miss(false),
        miss(true),
    ];
    for (i, (got, want)) in got.iter().zip(&want).enumerate() {
        assert!((got.0 - want.0).abs() < 1e-3 && (got.1, got.2, got.3) == (want.1, want.2, want.3) && (got.4 - want.4).abs() < 1e-4, "ray {i}: {got:?}, not {want:?}");
    }
    assert_eq!(got.len(), want.len());
    // What the glass on the way lets through: to the hit, and to the ray's end.
    let glass: Vec<[f32; 4]> = data.as_chunks::<12>().0.iter().map(|w| [w[7], w[8], w[9], w[10]].map(f32::from_bits)).collect();
    let near = |got: [f32; 4], want: [f32; 4]| got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4);
    assert!(near(glass[0], [1.0, 0.0, 0.0, 0.0]) && near(glass[7], [1.0; 4]), "no glass: {glass:?}");
    assert!(near(glass[11], [0.25, 0.25, 0.64, 1.0]), "a factor for each pane: {:?}", glass[11]);
    assert!(near(glass[12], [0.5, 0.0, 0.0, 0.0]), "only the pane before the wall, and no light past it: {:?}", glass[12]);
    assert!(near(glass[14], [0.125, 0.125, 0.512, 1.0]), "three panes: {:?}", glass[14]);
    assert!(near(glass[15], [0.5, 0.0, 0.0, 0.0]), "once, though the ray goes on from the back it passed: {:?}", glass[15]);
}
